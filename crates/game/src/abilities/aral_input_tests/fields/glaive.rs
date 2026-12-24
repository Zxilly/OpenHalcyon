//! ARAL 02. Original Glaive is 1504. The local six-seat control uses
//! 1500, with a Blackfeather target of known defense at 1501.
use super::*;
use halcyon_protocol::{AttributeChange, BuffDefinition as Def, ImpactBody, PlayTargetAbilityBody};
use halcyon_sim::Command;

type Original = BTreeMap<usize, Message>;
fn fixture() -> Original {
    fixtures::indexed(include_str!(
        "../../../modes/aral/fixtures/glaive_bloodsong.tsv"
    ))
    .map(|(_, n, m)| (n, m))
    .collect()
}

fn is(m: &Message, def: Def) -> bool {
    grant(m).is_some_and(|g| g.prefix.definition == def.as_raw())
}

fn hit(m: &Message) -> Option<ImpactBody> {
    m.is(Opcode::HealthImpact)
        .then(|| ImpactBody::read_body(&m.body).unwrap())
}

fn grant_id(m: &Message, expected: &Message) -> u32 {
    assert_eq!(m.known_opcode(), expected.known_opcode());
    let b = grant(m).unwrap().prefix;
    let e = grant(expected).unwrap().prefix;
    assert_eq!(
        (b.definition, b.duration_bits),
        (e.definition, e.duration_bits)
    );
    assert_eq!(b.source, 1500);
    assert_eq!(b.target, if e.source == e.target { 1500 } else { 1501 });
    b.instance
}

fn deltas(sent: &[Message], f: &Original, n: usize) {
    for offset in 0..2 {
        let mut expected = AttributeChange::read(&f[&(n + offset)]).unwrap();
        expected.actor = 1500;
        assert_eq!(
            AttributeChange::read(&sent[offset]),
            Some(expected),
            "#{n} {offset}"
        );
    }
}

const STACK: Def = Def::GlaiveAbilityPerkBloodsong;
const GRANT: Def = Def::GlaiveAbilityPerkGrantBloodsong;

fn setup(r: &mut Room) {
    for i in 2..6 {
        let x = if r.world.entities[i].team == 0 {
            -50.
        } else {
            50.
        };
        r.world.entities.set_position(i, Position { x, y: 4. });
    }
    r.world.entities.set_position(1, Position { x: 1.8, y: 4. });
    r.world.entities.set_max_hp(1, 30000.);
    r.world.entities.set_hp(1, 30000.);
    r.world.entities.set_hp(0, 500.);
    r.world.entities.set_energy(0, 400.);
    r.world
        .set_named_talent(
            1,
            Some((
                "Talent_Glaive_StunningBloodsong",
                std::num::NonZeroU8::new(10).unwrap(),
            )),
            GameData::builtin(),
        )
        .unwrap();
}

fn cast(r: &mut Room, play: &Message) {
    let p = PlayTargetAbilityBody::read_exact_or_padded(&play.body).unwrap();
    let request = RequestTargetAbilityBody {
        target: if p.target == u32::MAX { p.target } else { 1501 },
        selector: p.selector,
    }
    .encode_padded();
    r.receive(0, 0, request).unwrap();
}

fn attack(
    r: &mut Room,
    rx: &mut mpsc::Receiver<Delivery>,
    source: u32,
    target: u32,
) -> Vec<Message> {
    r.world.command(source, Command::Attack(target)).unwrap();
    let mut sent = vec![];
    for _ in 0..50 {
        let current = advance(r, rx, 1);
        let landed = current.iter().filter_map(hit).any(|p| {
            p.source == u32::from(wire_id(source))
                && p.target == u32::from(wire_id(target))
                && p.operand < 0.
        });
        sent.extend(current);
        if landed {
            r.world.command(source, Command::Stop).unwrap();
            return sent;
        }
    }
    panic!("attack missed");
}

#[tokio::test]
async fn late_openings_restore_only_per_hit_bloodsong_grants() {
    aral(EntityTemplate::Glaive, |r, rx| {
        setup(r);
        r.world.entities.set_ability_ranks(0, [0, 0, 1]);
        let instances = |batch: &[Message]| {
            batch
                .iter()
                .filter_map(grant)
                .filter(|b| b.prefix.target == 1500 && b.prefix.definition == STACK.as_raw())
                .map(|b| b.prefix.instance)
                .collect::<Vec<_>>()
        };
        let mut live = instances(&attack(r, rx, 1, 2));
        live.extend(instances(&attack(r, rx, 1, 2)));
        assert_eq!(live.len(), 2);
        assert_ne!(live[0], live[1]);
        let aggregate = r
            .world
            .active_actor_buffs(1)
            .into_iter()
            .find(|b| b.kind == halcyon_sim::SimBuffKind::GlaiveBloodsongStack)
            .unwrap();
        assert_eq!(aggregate.stacks, 2);
        for opening in late_openings(r) {
            assert_eq!(instances(&opening), live);
            assert!(
                !opening
                    .iter()
                    .filter_map(Message::buff_stack)
                    .any(|s| s.target == 1500 && s.instance == aggregate.instance)
            );
        }
    });
}

#[tokio::test]
async fn glaive_learn_and_clear_match_the_recorded_controller_and_both_stat_layers() {
    let f = fixture();
    aral(EntityTemplate::Glaive, |r, rx| {
        setup(r);
        let before = attack(r, rx, 1, 2);
        assert!(before.iter().all(|m| !is(m, GRANT) && !is(m, STACK)));
        let response = r
            .receive(
                0,
                0,
                RequestUpgradeAbilityBody { ability_slot: 2 }.encode_padded(),
            )
            .unwrap();
        assert_eq!(response.last(), Some(&Message::ability_learned(1500, 3)));
        let sent = advance(r, rx, 1);
        let active: Vec<_> = sent.iter().filter(|m| is(m, GRANT)).collect();
        assert_eq!(active.len(), 1);
        grant_id(active[0], &f[&14285]);
        let sent = attack(r, rx, 1, 2);
        let pos = sent.iter().position(|m| is(m, STACK)).unwrap();
        let primary = hit(&sent[pos - 1]).unwrap();
        assert_eq!(
            (primary.source, primary.target, primary.byte),
            (1500, 1501, 0)
        );
        let first = grant_id(&sent[pos], &f[&14390]);
        deltas(&sent[pos + 1..], &f, 14391);
        let restored = r
            .ability_wire
            .reconnect_frames(&r.world, &r.scene_views[0], 0);
        let pos = restored.iter().position(|m| is(m, STACK)).unwrap();
        assert_eq!(grant_id(&restored[pos], &f[&14390]), first);
        deltas(&restored[pos + 1..], &f, 14391);
        let shield = r.world.hero_stat_layers(1).shield;
        cast(r, &f[&14597]);
        let mut emitted = Vec::new();
        let mut impacts = Vec::new();
        for tick in 0..18 {
            let batch = advance(r, rx, 1);
            for (index, m) in batch.iter().enumerate() {
                if let Some(h) = hit(m)
                    && h.source == 1500
                    && h.target == 1501
                    && h.operand < 0.
                {
                    impacts.push((tick, emitted.len() + index, h));
                }
            }
            emitted.extend(batch);
        }
        assert_eq!(impacts.len(), 3, "{impacts:?}");
        let stun = grant(&f[&14606]).unwrap().prefix.definition;
        let stun_at = emitted
            .iter()
            .position(|m| grant(m).is_some_and(|g| g.prefix.definition == stun))
            .expect("stun");
        assert!(stun_at < impacts[0].1);
        grant_id(&emitted[stun_at], &f[&14606]);
        for ((tick, index, h), (n, dt)) in impacts.iter().zip([(14642, 0), (14673, 4), (14692, 6)])
        {
            let expected = hit(&f[&n]).unwrap();
            assert_eq!(*tick - impacts[0].0, dt);
            assert_eq!(
                (h.word, h.byte, h.flag),
                (expected.word, expected.byte, expected.flag)
            );
            assert!(
                (h.operand * (1. + shield / 100.) - expected.operand).abs() < 0.01,
                "#{n} {h:?} {shield}"
            );
            let heal = hit(&emitted[index + 1]).unwrap();
            let sample = hit(&f[&(n + 1)]).unwrap();
            assert_eq!(
                (heal.source, heal.target, heal.word, heal.byte),
                (sample.source, 1500, sample.word, sample.byte)
            );
            assert!((heal.operand + h.operand * 0.012).abs() < 0.001, "{heal:?}");
        }
        let at = emitted
            .iter()
            .position(|m| m.buff_stack().is_some_and(|b| b.instance == first))
            .expect("spent");
        let reset = emitted[at].buff_stack().unwrap();
        assert_eq!(
            (reset.target, reset.count),
            (1500, f[&14718].buff_stack().unwrap().count)
        );
        deltas(&emitted[at + 1..], &f, 14719);
        assert!(!emitted.iter().any(|m| is(m, STACK) || is(m, GRANT)));
    });
}

#[tokio::test]
async fn twisted_stroke_grants_once_between_a_guaranteed_crit_and_a_crystal_hit() {
    let f = fixture();
    aral(EntityTemplate::Glaive, |r, rx| {
        setup(r);
        r.world.entities.set_ability_ranks(0, [0, 2, 1]);
        let source = r.world.hero_stat_layers(0);
        let victim = r.world.hero_stat_layers(1);
        cast(r, &f[&16351]);
        let mut sent = Vec::new();
        let mut when = Vec::new();
        for tick in 0..12 {
            sent.extend(advance(r, rx, 1));
            when.resize(sent.len(), tick);
        }
        let cast = sent
            .iter()
            .position(|m| {
                m.is(Opcode::PlayTargetAbility)
                    && PlayTargetAbilityBody::read_exact_or_padded(&m.body)
                        .is_ok_and(|p| p.selector == 2)
            })
            .expect("B");
        grant_id(&sent[cast + 1], &f[&16352]);
        let pos = sent
            .iter()
            .position(|m| is(m, Def::GlaiveCritPfx))
            .expect("critical effect");
        grant_id(&sent[pos], &f[&16364]);
        let strike = sent
            .iter()
            .position(|m| hit(m).is_some_and(|p| p.source == 1500 && p.target == 1501))
            .expect("B impact");
        assert!(pos < strike);
        assert_eq!(when[strike] - when[cast], 2);
        grant_id(&sent[strike + 1], &f[&16367]);
        deltas(&sent[strike + 2..], &f, 16368);
        let physical = hit(&sent[strike]).unwrap();
        let bonus = hit(&sent[strike + 4]).unwrap();
        for (n, p) in [(16366, physical), (16371, bonus)] {
            let expected = hit(&f[&n]).unwrap();
            assert_eq!(
                (p.source, p.target, p.word, p.byte, p.flag),
                (1500, 1501, expected.word, expected.byte, expected.flag)
            );
        }
        let raw = (source.wp + source.wp_bonus)
            * (1. + source.wp_pct)
            * (1. + source.crit_damage + source.crit_damage_bonus);
        assert!(
            (physical.operand * (1. + victim.armor / 100.) + raw).abs() < 0.01,
            "{source:?} {victim:?} {physical:?}"
        );
        assert!(
            (bonus.operand * (1. + victim.shield / 100.) - hit(&f[&16371]).unwrap().operand).abs()
                < 0.01,
            "{source:?} {victim:?} {bonus:?}"
        );
        let heal = hit(&sent[strike + 5]).unwrap();
        assert_eq!(heal.source, u32::MAX);
        assert!((heal.operand + bonus.operand * 0.012).abs() < 0.001);
        assert_eq!(sent.iter().filter(|m| is(m, STACK)).count(), 1);
    });
}

#[tokio::test]
async fn bloodsong_replays_the_34_landed_attacks_across_death_and_three_casts() {
    let f = fixture();
    aral(EntityTemplate::Glaive, |r, rx| {
        setup(r);
        r.world.entities.set_ability_ranks(0, [0, 2, 1]);
        let mut controller = None;
        let mut grants = 0;
        let mut count = 0;
        let mut casts = 0;
        for (&n, m) in &f {
            if is(m, STACK) {
                // Reuse the original incoming/outgoing order. Separate
                // attacks by a full recovery to isolate the on-hit path.
                let p = f.range(..n).rev().find_map(|(_, m)| hit(m)).unwrap();
                assert!(p.operand < 0.);
                let (attacker, target) = if p.source == 1504 {
                    (1, 2)
                } else {
                    assert_eq!(p.target, 1504);
                    (2, 1)
                };
                r.world
                    .entities
                    .set_hp(0, if n == 19194 { 1. } else { 800. });
                let sent = attack(r, rx, attacker, target);
                let at = sent
                    .iter()
                    .position(|m| is(m, STACK))
                    .unwrap_or_else(|| panic!("grant #{n}"));
                let instance = grant_id(&sent[at], m);
                assert_ne!(controller, Some(instance));
                controller.get_or_insert(instance);
                deltas(&sent[at + 1..], &f, n + 1);
                assert_eq!(sent.iter().filter(|m| is(m, STACK)).count(), 1, "#{n}");
                count += 1;
                grants += 1;
            }
            if n == 19226 {
                assert!(r.world.entities.hp(0) <= 0.);
                assert_eq!(count, 16);
                r.world.tick = r.world.entities.respawn_tick(0);
                advance(r, rx, 2);
                assert!(r.world.entities.hp(0) > 0.);
                r.world.entities.set_position(0, Position { x: 0., y: 4. });
                r.world.entities.set_position(1, Position { x: 1.8, y: 4. });
                let restored = r
                    .ability_wire
                    .reconnect_frames(&r.world, &r.scene_views[0], 0);
                let clear = restored
                    .iter()
                    .position(|m| {
                        m.buff_stack()
                            .is_some_and(|b| Some(b.instance) == controller && b.count == 0)
                    })
                    .unwrap();
                assert_eq!(
                    restored[clear + 1..]
                        .iter()
                        .filter(|m| is(m, STACK))
                        .count(),
                    count
                );
            }
            if let Some(original) = m.buff_stack() {
                assert_eq!(
                    original.instance,
                    grant(&f[&14390]).unwrap().prefix.instance
                );
                let (play, stacks, hits) = match n {
                    14718 => (14597, 1, [14642, 14673, 14692]),
                    17565 => (17395, 6, [17453, 17513, 17530]),
                    27951 => (27737, 16, [27799, 27862, 27895]),
                    _ => panic!("unexpected clear #{n}"),
                };
                assert_eq!(count, stacks);
                let shield = r.world.hero_stat_layers(1).shield;
                if casts != 0 {
                    r.world.tick += 17 * TICK_HZ;
                }
                r.world.entities.set_energy(0, 400.);
                cast(r, &f[&play]);
                let sent = advance(r, rx, 22);
                let impacts: Vec<_> = sent
                    .iter()
                    .filter_map(hit)
                    .filter(|p| p.source == 1500 && p.target == 1501 && p.byte == 1)
                    .collect();
                assert_eq!(impacts.len(), 3, "#{play} {impacts:?}");
                for (h, packet) in impacts.iter().zip(hits) {
                    let expected = hit(&f[&packet]).unwrap();
                    assert!(
                        (h.operand * (1. + shield / 100.) - expected.operand).abs() < 0.01,
                        "#{packet} {h:?} {shield}"
                    );
                }
                let at = sent
                    .iter()
                    .position(|m| {
                        m.buff_stack().is_some_and(|b| {
                            Some(b.instance) == controller && b.count == original.count
                        })
                    })
                    .unwrap();
                deltas(&sent[at + 1..], &f, n + 1);
                casts += 1;
                count = 0;
            }
        }
        assert_eq!((grants, casts, count), (34, 3, 11));
    });
}

fn afterburn() -> Original {
    fixtures::indexed(include_str!(
        "../../../modes/aral/fixtures/glaive_afterburn.tsv"
    ))
    .map(|(_, n, m)| (n, m))
    .collect()
}
fn range_delta(actual: &Message, expected: &Message) {
    let mut expected = AttributeChange::read(expected).unwrap();
    expected.actor = 1500;
    assert_eq!(AttributeChange::read(actual), Some(expected));
}
fn launch(r: &mut Room, rx: &mut mpsc::Receiver<Delivery>, f: &Original, n: usize) -> Vec<Message> {
    let aim = PlayPointAbilityBody::read_exact_or_padded(&f[&n].body).unwrap();
    let origin = PositionBody::read_body(&f[&(n + 1)].body).unwrap();
    r.world.entities.set_ability_ranks(0, [3, 2, 1]);
    r.world.entities.set_position(
        0,
        Position {
            x: origin.x,
            y: origin.y,
        },
    );
    r.world.entities.set_energy(0, 400.);
    let request = RequestPointAbilityBody {
        coordinates: aim.coordinates,
        selector: aim.selector,
    }
    .encode_padded();
    r.receive(0, 0, request).unwrap();
    advance(r, rx, 12)
}

#[tokio::test]
async fn glaive_afterburn_replays_all_three_dashes_including_two_short_aims() {
    use halcyon_protocol::OverrideAbilityBody;
    let f = afterburn();
    for (n, armed, ended) in [
        (15106, 15155, 15160),
        (18686, 18735, 18741),
        (27558, 27651, 27656),
    ] {
        aral(EntityTemplate::Glaive, |r, rx| {
            let range = r.world.entity_attack_range(0);
            let sent = launch(r, rx, &f, n);
            let play = sent
                .iter()
                .position(|m| m.is(Opcode::PlayPointAbility))
                .expect("416");
            let dash = sent
                .iter()
                .position(|m| m.forced_move().is_some_and(|a| a.actor == 1500))
                .expect("dash");
            let projectile = sent
                .iter()
                .position(|m| tracked(m).is_some_and(|p| p.operand == 21))
                .expect("projectile");
            let p = tracked(&sent[projectile]).unwrap();
            let sample = tracked(&f[&(n + 4)]).unwrap();
            let active = sent
                .iter()
                .position(|m| is(m, Def::GlaiveAfterburnKnockbackWindUp))
                .expect("windup");
            let finish = sent
                .iter()
                .position(|m| end(m, p.projectile).is_some())
                .expect("end");
            assert!(
                play < projectile && projectile < dash && dash < active && active < finish,
                "#{n} {play} {projectile} {dash} {active} {finish}"
            );
            grant_id(&sent[play + 2], &f[&(n + 2)]);
            grant_id(&sent[play + 3], &f[&(n + 3)]);
            assert_eq!(
                grant(&sent[play + 3]).unwrap().extras,
                grant(&f[&(n + 3)]).unwrap().extras
            );
            assert_eq!(
                (p.profile_word, p.values, p.operand, p.slots),
                (sample.profile_word, sample.values, sample.operand, [16; 3])
            );
            let anchor = PositionBody::read_body(&f[&(n + 1)].body).unwrap();
            assert_eq!(sent[play + 1], Message::position(1500, anchor.x, anchor.y));
            assert_eq!(sent[dash + 1], sent[play + 1]);
            let motion = sent[dash].forced_move().unwrap();
            let original = f[&(n + 5)].forced_move().unwrap();
            near(motion.destination, original.destination);
            assert_eq!((motion.mode, motion.speed), (original.mode, original.speed));
            let (pos, flag) = end(&sent[finish], p.projectile).unwrap();
            let (dest, expected_flag) = end(&f[&ended], sample.projectile).unwrap();
            near(pos, dest);
            assert_eq!(flag, expected_flag);
            grant_id(&sent[active], &f[&armed]);
            range_delta(&sent[active + 1], &f[&(armed + 1)]);
            for offset in 2..=4 {
                let mut expected =
                    OverrideAbilityBody::read_exact_or_padded(&f[&(armed + offset)].body).unwrap();
                expected.actor = 1500;
                assert_eq!(sent[active + offset], expected.encode_padded());
            }
            assert_eq!(r.world.entity_attack_range(0), range + 1.);
        });
    }
}

#[tokio::test]
async fn glaive_punts_both_recorded_targets_and_resets_range_and_all_four_keys_once() {
    use halcyon_protocol::ClearAbilityOverrideBody;
    let f = afterburn();
    for (dash, play, stun, punt, impact) in [
        (15106, 15345, 15369, 15386, 15391),
        (27558, 28019, 28023, 28040, 28045),
    ] {
        aral(EntityTemplate::Glaive, |r, rx| {
            let range = r.world.entity_attack_range(0);
            let launched = launch(r, rx, &f, dash);
            let windup = launched
                .iter()
                .filter_map(grant)
                .find(|b| b.prefix.definition == Def::GlaiveAfterburnKnockbackWindUp.as_raw())
                .unwrap();
            for (i, n) in [(0, play + 1), (1, stun + 1)] {
                let pos = PositionBody::read_body(&f[&n].body).unwrap();
                r.world
                    .entities
                    .set_position(i, Position { x: pos.x, y: pos.y });
            }
            declare_victim(r, 1, 17);
            r.world.entities.set_max_hp(1, 3000.);
            r.world.entities.set_hp(1, 3000.);
            let mut sent = attack(r, rx, 1, 2);
            sent.extend(advance(r, rx, 2));
            let played = sent
                .iter()
                .position(|m| {
                    m.is(Opcode::PlayTargetAbility)
                        && PlayTargetAbilityBody::read_exact_or_padded(&m.body)
                            .is_ok_and(|p| p.selector == 1 && p.target == 1501)
                })
                .expect("punt");
            let interrupted = sent
                .iter()
                .position(|m| is(m, Def::Stunned))
                .expect("interrupt");
            let moved = sent
                .iter()
                .position(|m| m.forced_move().is_some_and(|m| m.actor == 1501))
                .expect("move");
            let landed = sent
                .iter()
                .position(|m| hit(m).is_some_and(|h| h.source == 1500 && h.target == 1501))
                .expect("impact");
            assert!(played < interrupted && interrupted < moved && moved < landed);
            grant_id(&sent[interrupted], &f[&stun]);
            let m = sent[moved].forced_move().unwrap();
            let expected = f[&punt].forced_move().unwrap();
            assert_eq!((m.mode, m.speed), (expected.mode, expected.speed));
            near(m.destination, expected.destination);
            let lock = sent
                .iter()
                .position(|m| is(m, Def::DisplacementLock))
                .expect("displacement");
            assert!(lock > moved && lock < landed);
            let duration = grant(&sent[lock]).unwrap().prefix.duration();
            assert!((duration - grant(&f[&(punt + 2)]).unwrap().prefix.duration()).abs() < 0.001);
            for (idx, target, source) in [(landed - 2, 1500, 1501), (landed - 1, 1501, 1500)] {
                let reveal = grant(&sent[idx]).unwrap().prefix;
                let expected = grant(&f[&(impact - 1)]).unwrap().prefix;
                assert_eq!(
                    (
                        reveal.definition,
                        reveal.target,
                        reveal.source,
                        reveal.duration_bits
                    ),
                    (expected.definition, target, source, expected.duration_bits)
                );
            }
            let sample = hit(&f[&impact]).unwrap();
            assert_eq!(hit(&sent[landed]).unwrap().word, sample.word);
            assert!(is(&sent[landed + 1], STACK));
            let at = sent
                .iter()
                .position(|m| {
                    m.buff_mutation()
                        .is_some_and(|b| b.instance == windup.prefix.instance)
                })
                .expect("windup cancel");
            assert!(at > landed);
            range_delta(&sent[at + 1], &f[&(impact + 5)]);
            for offset in 2..=5 {
                let mut expected =
                    ClearAbilityOverrideBody::read_exact_or_padded(&f[&(impact + 4 + offset)].body)
                        .unwrap();
                expected.actor = 1500;
                assert_eq!(sent[at + offset], expected.encode_padded());
            }
            assert_eq!(r.world.entity_attack_range(0), range);
        });
    }
}

#[tokio::test]
async fn glaive_death_before_punt_restores_range_and_keys_without_a_buff_cancel() {
    use halcyon_protocol::ClearAbilityOverrideBody;
    let f = afterburn();
    aral(EntityTemplate::Glaive, |r, rx| {
        let launched = launch(r, rx, &f, 18686);
        let id = launched
            .iter()
            .filter_map(grant)
            .find(|g| g.prefix.definition == Def::GlaiveAfterburnKnockbackWindUp.as_raw())
            .unwrap()
            .prefix
            .instance;
        r.world.entities.set_position(0, Position { x: 0., y: 4. });
        r.world.entities.set_position(1, Position { x: 1., y: 4. });
        r.world.entities.set_hp(0, 1.);
        declare_victim(r, 1, 17);
        let mut sent = attack(r, rx, 2, 1);
        sent.extend(advance(r, rx, 2));
        let death = sent
            .iter()
            .position(|m| m.is(Opcode::ActorDeath))
            .expect("death");
        let at = sent
            .iter()
            .position(|m| {
                AttributeChange::read(m).is_some_and(|d| d.actor == 1500 && d.index == 16)
            })
            .expect("range");
        assert!(death < at);
        range_delta(&sent[at], &f[&19227]);
        for offset in 1..=4 {
            let mut expected =
                ClearAbilityOverrideBody::read_exact_or_padded(&f[&(19227 + offset)].body).unwrap();
            expected.actor = 1500;
            assert_eq!(sent[at + offset], expected.encode_padded());
        }
        assert!(
            !sent
                .iter()
                .any(|m| m.buff_mutation().is_some_and(|b| b.instance == id))
        );
    });
}

#[tokio::test]
async fn glaive_lethal_minion_strike_shows_both_components_with_one_death() {
    let f = fixture();
    aral(EntityTemplate::Glaive, |r, rx| {
        let home = r.world.entities.position(2);
        r.world.entities.set_position(0, home);
        r.world.entities.set_gold(0, 5000);
        r.world
            .purchase(1, halcyon_sim::BasicItem::BarbedNeedle)
            .unwrap();
        r.world.tick = 15 * TICK_HZ - 1;
        advance(r, rx, 2);
        let minion = r
            .world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Minion && e.team == 1)
            .expect("first wave");
        let victim = u32::from(wire_id(r.world.entities[minion].id));
        setup(r);
        r.world.entities.set_position(0, Position { x: 0., y: 4. });
        r.world.entities.set_ability_ranks(0, [0, 2, 1]);
        r.world.entities.set_position(1, Position { x: 45., y: 4. });
        r.world
            .entities
            .set_position(minion, Position { x: 2., y: 4. });
        r.world.entities.set_hp(minion, 78.);
        declare_victim(r, minion, 52);
        r.receive(
            0,
            0,
            RequestTargetAbilityBody {
                target: victim,
                selector: 2,
            }
            .encode_padded(),
        )
        .unwrap();
        let sent = advance(r, rx, 13);
        let at = sent
            .iter()
            .position(|m| hit(m).is_some_and(|p| p.target == victim && p.source == 1500))
            .unwrap_or_else(|| {
                panic!(
                    "missing impact on {victim}: {:?}",
                    sent.iter().filter_map(hit).collect::<Vec<_>>()
                )
            });
        let book = hit(&sent[at - 1]).expect("flat heal");
        assert_eq!(
            (book.source, book.target, book.operand),
            (1500, 1500, hit(&f[&16365]).unwrap().operand)
        );
        let physical = hit(&sent[at]).unwrap();
        assert_eq!(
            (physical.word, physical.flag),
            (hit(&f[&16366]).unwrap().word, 1)
        );
        assert!(physical.operand < -78.);
        assert!(is(&sent[at + 1], STACK));
        let vamp = hit(&sent[at + 4]).unwrap();
        assert!((vamp.operand - 7.8).abs() < 0.001, "{vamp:?}");
        let bonus = hit(&sent[at + 5]).unwrap();
        let sample = hit(&f[&16371]).unwrap();
        assert_eq!(
            (bonus.target, bonus.operand, bonus.word, bonus.byte),
            (victim, sample.operand, sample.word, sample.byte)
        );
        let heal = hit(&sent[at + 6]).unwrap();
        assert!((heal.operand - 2.24).abs() < 0.001, "{heal:?}");
        assert_eq!(sent.iter().filter(|m| m.is(Opcode::ActorDeath)).count(), 1);
        assert!(sent[at + 7..].iter().any(|m| m.is(Opcode::ActorDeath)));
    });
}

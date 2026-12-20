//! Original 00 scan, dash, dual-component strike and shared attack timer.
use super::overload::{charge, grant_ids, impact, setup, snapshot};
use super::*;
use halcyon_protocol::{
    BuffChange, CooldownMode, GrantAbilityBody, HealthImpactType, LevelUpBody, ModifyCooldownBody,
};
use halcyon_sim::{ProjectileDefinition, SimBuffKind};

const SCAN: BuffDefinition = BuffDefinition::AlphaAScan;
const SLOW: BuffDefinition = BuffDefinition::AlphaASlow;
const THRUSTER: BuffDefinition = BuffDefinition::AlphaThrusterPfx;

fn trace() -> BTreeMap<usize, Message> {
    fixtures::indexed(include_str!(
        "../../../../modes/aral/fixtures/alpha_directive.tsv"
    ))
    .map(|(game, n, msg)| {
        assert_eq!(game, 0);
        (n, msg)
    })
    .collect()
}

fn marker(m: &Message, definition: BuffDefinition) -> Option<BuffPrefix> {
    grant(m)
        .map(|g| g.prefix)
        .filter(|p| p.definition == definition.as_raw())
}

fn directed(m: &Message) -> Option<ProjectileFire<'_, 8, 2>> {
    match m.fields().ok()? {
        Fields::Projectile(ProjectileAction::FireDirected(p))
            if p.operand == ProjectileDefinition::AlphaPrimeDirective as u16 =>
        {
            Some(p)
        }
        _ => None,
    }
}

fn recovery(m: &Message) -> Option<ModifyCooldownBody> {
    if !m.is(Opcode::ModifyCooldown) {
        return None;
    }
    let cd = ModifyCooldownBody::read_exact_or_padded(&m.body).unwrap();
    (cd.key == crate::abilities::cooldowns::SHARED_ATTACK_KEY
        && cd.cooldown_mode() == Some(CooldownMode::Set))
    .then_some(cd)
}

fn cancels(m: &Message, id: u32) -> bool {
    m.buff_mutation()
        .is_some_and(|b| b.instance == id && b.change == BuffChange::Cancel)
}

#[test]
fn original_scans_select_one_target_and_only_a_hit_stops_the_projectile() {
    let f = trace();
    let mut rank = 0;
    let mut counts = (0, 0, 0);
    for (&i, m) in &f {
        if m.is(Opcode::GrantAbility) {
            let point = GrantAbilityBody::read_exact_or_padded(&m.body).unwrap();
            assert_eq!((point.actor, point.operand), (1501, 0));
            rank += 1;
        }
        let Some(shot) = directed(m) else { continue };
        counts.0 += 1;
        assert_eq!(
            shot.profile_word,
            halcyon_data::fnv1a_32_const("EyeLaserShot")
        );
        assert_eq!(&shot.values[3..5], &shot.values[5..7]);
        assert_eq!(shot.values[7], 0.);
        let scan = marker(&f[&(i + 1)], SCAN).unwrap();
        let range = if rank == 5 { 12. } else { 10. };
        assert_eq!(
            scan.duration_bits,
            BuffPrefix::truncated_duration_bits(range / 30. + 0.1)
        );
        let cancellation = f.range(i..).find(|(_, m)| cancels(m, scan.instance));
        let stop = f.range(i..).find_map(|(_, m)| end(m, shot.projectile));
        if i == 78640 {
            assert!(cancellation.is_none() && stop.is_none());
            continue;
        }
        let (&j, _) = cancellation.unwrap();
        let (position, flag) = stop.unwrap();
        let distance = (position[0] - shot.values[0]).hypot(position[2] - shot.values[2]);
        assert!(
            [1., 4., 7., 10., 12.]
                .iter()
                .any(|&d| (distance - d).abs() < 0.1)
        );
        assert!((position[1] - shot.values[1] - 0.0675).abs() < 1e-6);
        assert_eq!(flag, 1);
        let slow = marker(&f[&(j + 1)], SLOW).unwrap();
        let play = f
            .range(i..j)
            .find(|(_, m)| m.is(Opcode::PlayTargetAbility))
            .unwrap()
            .1;
        let play = PlayTargetAbilityBody::read_exact_or_padded(&play.body).unwrap();
        assert_eq!(
            (play.actor, play.target, play.selector),
            (1501, slow.target, 3)
        );
        assert_eq!(
            (slow.source, slow.duration_bits),
            (1501, BuffPrefix::truncated_duration_bits(1.5))
        );
        let (&k, dash) = f
            .range(i..)
            .find(|(_, m)| m.forced_move().is_some())
            .unwrap();
        let motion = dash.forced_move().unwrap();
        let p = marker(&f[&(k - 1)], THRUSTER).unwrap();
        assert_eq!(p.duration_bits, BuffPrefix::truncated_duration_bits(0.2));
        let anchor = PositionBody::read_body(&f[&(k + 1)].body).unwrap();
        let distance = (anchor.x - motion.destination[0])
            .hypot(anchor.y - motion.destination[2])
            .hypot(motion.destination[1]);
        assert!((distance / motion.speed - 0.2).abs() < 1e-6, "#{k}");
        counts.1 += 1;
        counts.2 += usize::from(slow.target == 2015);
    }
    assert_eq!(counts, (10, 9, 1));
}

#[test]
fn all_twenty_three_pairs_and_seventy_five_shared_timers_follow_live_attributes() {
    let mut timeline = trace();
    let charges = fixtures::indexed(include_str!(
        "../../../../modes/aral/fixtures/alpha_overload.tsv"
    ))
    .filter(|(_, _, m)| marker(m, BuffDefinition::AlphaCoreOverloadStacksBuff).is_some());
    for (game, n, m) in charges.chain(fixtures::indexed(include_str!(
        "../../../../modes/aral/fixtures/alpha_recovery.tsv"
    ))) {
        assert_eq!(game, 0);
        assert!(timeline.insert(n, m).is_none());
    }
    let mut speed = 0_f32;
    let mut atlas = 1_f32;
    let mut level = 4;
    let mut pending = None;
    let mut charge = None;
    let mut counts = (0, 0, 0);
    let mut interrupted = vec![];
    let mut impaired = vec![];
    for (n, m) in timeline {
        if m.is(Opcode::LevelUp) {
            let up = LevelUpBody::read_exact_or_padded(&m.body).unwrap();
            if up.actor == 1501 {
                level += up.operand;
            }
        }
        if let Some(change) = AttributeChange::read(&m)
            && (change.actor, change.index) == (1501, 15)
        {
            match change.layer {
                1 => speed += change.value,
                2 => atlas += change.value,
                layer => panic!("unexpected attack speed layer {layer}"),
            }
        }
        if marker(&m, BuffDefinition::AlphaCoreOverloadStacksBuff).is_some() {
            assert!(charge.replace(n).is_none());
        }
        let detonation = m.is(Opcode::PlayTargetAbility)
            && PlayTargetAbilityBody::read_exact_or_padded(&m.body).is_ok_and(|p| p.selector == 4);
        if (marker(&m, BuffDefinition::Stunned).is_some() || detonation)
            && let Some(start) = charge.take()
        {
            interrupted.push((start, n));
        }
        if let Some(hit) = impact(&m).filter(|p| p.source == 1501 && p.operand < 0.) {
            if let Some(target) = pending.take() {
                assert_eq!(
                    (hit.target, hit.word, hit.impact_type()),
                    (target, 66, HealthImpactType::Crystal)
                );
                counts.0 += 1;
            } else {
                assert_eq!(
                    (hit.word, hit.impact_type()),
                    (74, HealthImpactType::Weapon)
                );
                pending = Some(hit.target);
            }
        }
        if let Some(cd) = recovery(&m) {
            assert_eq!(cd.owner, 1501);
            assert!(pending.is_none());
            let period = if charge.take().is_some() {
                counts.2 += 1;
                0.35_f32
            } else {
                counts.1 += 1;
                0.7_f32
            };
            if atlas < 1. {
                impaired.push(n);
            }
            let base = 0.033_f32.mul_add((level - 1) as f32, 1.);
            let expected =
                f64::from(period) / (f64::from(base) + f64::from(speed)) / f64::from(atlas);
            assert_eq!(cd.value.to_bits(), (expected as f32).to_bits(), "#{n}");
        }
    }
    assert_eq!(counts, (23, 7, 68));
    assert_eq!(
        interrupted,
        [(23969, 23976), (56694, 56743), (88835, 88857)]
    );
    assert_eq!(impaired, [75042, 75572]);
    assert!(charge.is_none() && pending.is_none());
}

#[tokio::test]
async fn core_charge_delays_the_timer_until_after_its_new_speed_grant_and_applies_atlas() {
    use halcyon_sim::ItemTarget;
    let (_, _, record) = fixtures::indexed(include_str!(
        "../../../../modes/aral/fixtures/alpha_recovery.tsv"
    ))
    .find(|(_, n, _)| *n == 8468)
    .unwrap();
    aral(EntityTemplate::Alpha, |r, rx| {
        r.world.entities.set_level(0, 4);
        setup(r, true);
        let origin = r.world.entities.position(1);
        r.world
            .entities
            .set_position(1, r.world.entities.position(3));
        r.world.entities.set_gold(1, 10_000);
        let instance = r
            .world
            .purchase(2, BasicItem::AtlasPauldron)
            .unwrap()
            .granted
            .instance;
        r.world.entities.set_position(1, origin);
        let mut expected = recovery(&record).unwrap();
        expected.owner = 1500;
        let first = charge(r, rx);
        assert!(!first.iter().any(|m| recovery(m).is_some()));
        assert!(
            !advance(r, rx, TICK_HZ / 5 - 1)
                .iter()
                .any(|m| recovery(m).is_some())
        );
        assert_eq!(advance(r, rx, 1).iter().find_map(recovery), Some(expected));
        r.world
            .command(
                2,
                Command::ActivateItem {
                    instance,
                    target: ItemTarget::SelfCast,
                },
            )
            .unwrap();
        advance(r, rx, TICK_HZ + 16);
        assert!(r.world.aral_atlas(1).is_some());
        charge(r, rx);
        let second = advance(r, rx, TICK_HZ / 5);
        let rate = f64::from(0.033_f32.mul_add(3., 1.)) + f64::from(0.3_f32);
        expected.value = (f64::from(0.35_f32) / rate / 0.5) as f32;
        assert_eq!(second.iter().find_map(recovery), Some(expected));
    });
}

fn aim(r: &mut Room, rank: u8, x: f32) {
    r.world.entities.set_ability_ranks(0, [rank, 3, 0]);
    r.world.practice_reset_cooldowns(1).unwrap();
    r.world.command(1, Command::Stop).unwrap();
    r.world.entities.set_position(0, Position { x: 0., y: 4. });
    r.world.entities.set_position(1, Position { x: 4., y: 4. });
    r.receive(
        0,
        0,
        RequestPointAbilityBody {
            coordinates: [x, 0.0373975, 4.],
            selector: 0,
        }
        .encode_padded(),
    )
    .unwrap();
}

fn speed_stacks(r: &Room) -> u32 {
    r.world
        .active_attack_speed_grant(1, SimBuffKind::AlphaCoreOverload)
        .map_or(0, |(b, _)| b.stacks)
}

#[tokio::test]
async fn prime_time_only_fortifies_for_the_negative_stacks_actually_spent() {
    // Talent_Alpha_PrimeTime in talents_full.json. The original ARAL
    // match uses Core Overclock and cannot establish this talent's timing.
    aral(EntityTemplate::Alpha, |r, rx| {
        setup(r, false);
        r.world
            .set_named_talent(
                1,
                Some(("Talent_Alpha_PrimeTime", std::num::NonZeroU8::MIN)),
                GameData::builtin(),
            )
            .unwrap();
        let [positive, cost] = grant_ids(&charge(r, rx));
        advance(r, rx, TICK_HZ / 2);
        aim(r, 3, 9.);
        let first = advance(r, rx, 2 * TICK_HZ);
        assert!(first.iter().any(|m| cancels(m, cost)));
        assert_eq!(
            r.world.entities.shield_state(0).fortified_health,
            r.world.entities.max_hp(0) * 0.15
        );
        advance(r, rx, 3 * TICK_HZ);
        assert_eq!(r.world.entities.shield_state(0).fortified_health, 0.);
        assert!(
            snapshot(r)
                .iter()
                .any(|m| grant(m).is_some_and(|b| b.prefix.instance == positive))
        );
        aim(r, 3, 9.);
        let second = advance(r, rx, 2 * TICK_HZ);
        assert!(second.iter().any(|m| recovery(m).is_some()));
        assert_eq!(r.world.entities.shield_state(0).fortified_health, 0.);
    });
}

#[tokio::test]
async fn empty_scan_expires_locally_without_a_dash_or_recovery() {
    aral(EntityTemplate::Alpha, |r, rx| {
        setup(r, true);
        aim(r, 5, -10.);
        // Inside the muzzle's radius, but behind the scan direction.
        r.world.entities.set_position(1, Position { x: 1., y: 4. });
        let mut sent = vec![];
        for _ in 0..TICK_HZ {
            sent.extend(advance(r, rx, 1));
            if sent.iter().any(|m| marker(m, SCAN).is_some()) {
                break;
            }
        }
        let i = sent
            .iter()
            .position(|m| directed(m).is_some())
            .expect("Prime Directive launch");
        let shot = directed(&sent[i]).unwrap().projectile;
        let scan = marker(&sent[i + 1], SCAN).unwrap();
        assert_eq!(scan.duration_bits, BuffPrefix::truncated_duration_bits(0.5));
        assert!(
            snapshot(r)
                .iter()
                .any(|m| marker(m, SCAN).is_some_and(|b| b.instance == scan.instance))
        );
        sent.extend(advance(r, rx, TICK_HZ));
        assert!(!snapshot(r).iter().any(|m| marker(m, SCAN).is_some()));
        assert!(!sent.iter().any(|m| cancels(m, scan.instance)
            || end(m, shot).is_some()
            || recovery(m).is_some()
            || m.forced_move().is_some()
            || marker(m, SLOW).is_some()));
        assert_eq!(r.world.entities.position(0), Position { x: 0., y: 4. });
    });
}

fn lane(r: &mut Room, rx: &mut mpsc::Receiver<Delivery>, level: u8) -> usize {
    r.world.entities.set_level(0, 4);
    setup(r, true);
    for item in [
        BasicItem::HeavySteel,
        BasicItem::SwiftShooter,
        BasicItem::SwiftShooter,
    ] {
        equip(r, item);
    }
    for lv in 4..level {
        let xp = r.world.native_xp_required(lv).unwrap();
        r.world.award_mode_pace(0, xp);
    }
    assert_eq!(r.world.entities.level(0), level);
    r.world.tick = 15 * TICK_HZ - 1;
    advance(r, rx, 3 * TICK_HZ + 1);
    r.world
        .entities
        .iter()
        .position(|e| e.kind == Kind::Minion && e.team == 1)
        .unwrap()
}

fn four_stacks(r: &mut Room, rx: &mut mpsc::Receiver<Delivery>) -> [u32; 2] {
    let first = grant_ids(&charge(r, rx));
    for _ in 0..3 {
        advance(r, rx, TICK_HZ / 2);
        charge(r, rx);
    }
    advance(r, rx, TICK_HZ / 2);
    assert_eq!(speed_stacks(r), 4);
    first
}

fn place_minion(r: &mut Room, i: usize) {
    r.world.entities.set_position(i, Position { x: 3., y: 4. });
    r.world.entities.set_order(i, Command::Stop);
}

fn assert_pair(sent: &[Message], victim: u32, sample: usize) -> usize {
    let f = trace();
    let got = sent
        .iter()
        .position(|m| {
            impact(m).is_some_and(|p| p.source == 1500 && p.target == victim && p.word == 74)
        })
        .expect("weapon hit");
    for offset in 0..4 {
        let mut expected = impact(&f[&(sample + offset)]).unwrap();
        if expected.source == 1501 {
            expected.source = 1500;
            expected.target = victim;
        } else {
            expected.target = 1500;
        }
        assert_eq!(
            impact(&sent[got + offset]),
            Some(expected),
            "#{}",
            sample + offset
        );
    }
    got
}

fn equip_lyra(r: &mut Room, f: &BTreeMap<usize, Message>) {
    use halcyon_protocol::ItemGrantBody;
    let before = r.world.entities.position(1);
    r.world
        .entities
        .set_position(1, r.world.entities.position(3));
    r.world.entities.set_gold(1, 10_000);
    for (n, item) in [
        (4523, BasicItem::Warmail),
        (63116, BasicItem::Lifespring),
        (63304, BasicItem::FountainOfRenewal),
    ] {
        let bought = ItemGrantBody::read_exact_or_padded(&f[&n].body).unwrap();
        assert_eq!((bought.actor, bought.item), (1502, item.template()));
        let purchase = r.world.purchase(2, item).unwrap();
        if item == BasicItem::FountainOfRenewal {
            assert_eq!(purchase.consumed.len(), 2);
        }
    }
    r.world.entities.set_position(1, before);
    for (n, delta) in [(4524, 30.), (63298, -30.), (63306, 40.)] {
        for (i, index) in [(n, 7), (n + 1, 8)] {
            let change = AttributeChange::read(&f[&i]).unwrap();
            assert_eq!(
                (change.actor, change.index, change.layer, change.value),
                (1502, index, 1, delta)
            );
        }
    }
}

fn assert_dash(sent: &[Message], f: &BTreeMap<usize, Message>, n: usize) {
    let motion = f[&n].forced_move().unwrap();
    let mut anchor = PositionBody::read_body(&f[&(n + 1)].body).unwrap();
    anchor.actor = 1500;
    let thrust = sent
        .iter()
        .position(|m| marker(m, THRUSTER).is_some())
        .unwrap();
    let dash = sent[thrust + 1].forced_move().unwrap();
    assert_eq!((dash.actor, dash.mode), (1500, motion.mode));
    assert!(
        (dash.speed - motion.speed).abs() < 0.001,
        "#{n}: {dash:?} vs {motion:?}"
    );
    for (actual, expected) in dash.destination.into_iter().zip(motion.destination) {
        assert!(
            (actual - expected).abs() < 0.001,
            "#{n}: {dash:?} vs {motion:?}"
        );
    }
    assert_eq!(
        PositionBody::read_body(&sent[thrust + 2].body).unwrap(),
        anchor
    );
}

#[tokio::test]
async fn one_stack_against_lyras_fountain_delivers_the_same_motion_and_pair_to_both_teams() {
    let f = trace();
    aral_with_opponent(
        EntityTemplate::Alpha,
        Some(EntityTemplate::Lyra),
        |r, rx| {
            equip_lyra(r, &f);
            lane(r, rx, 9);
            let xp = r.world.native_xp_required(9).unwrap();
            r.world.entities.set_xp(0, xp - 1.);
            r.world.award_mode_pace(0, 1.);
            let mut levels = [4, 4];
            for (_, m) in f.range(..66037).filter(|(_, m)| m.is(Opcode::LevelUp)) {
                let up = LevelUpBody::read_exact_or_padded(&m.body).unwrap();
                levels[(up.actor - 1501) as usize] += up.operand;
            }
            assert_eq!(levels, [10, 9]);
            assert_eq!([0, 1].map(|i| u32::from(r.world.entities.level(i))), levels);

            // #64273 clears a full group before #65689 adds a single grant.
            // The layer's residual f32 rounding contributes to #66300.
            four_stacks(r, rx);
            advance(r, rx, 9 * TICK_HZ);
            assert_eq!(speed_stacks(r), 0);
            let [positive, cost] = grant_ids(&charge(r, rx));
            advance(r, rx, TICK_HZ / 2);
            let play = PlayPointAbilityBody::read_exact_or_padded(&f[&66037].body).unwrap();
            // The stop at #66036 interrupts a movement from #66028.
            let prior = PositionBody::read_body(&f[&66028].body).unwrap();
            r.world.entities.set_position(
                0,
                Position {
                    x: prior.x,
                    y: prior.y,
                },
            );
            let [x, _, y] = play.coordinates;
            r.world
                .command(1, Command::MoveTo(Position { x, y }))
                .unwrap();
            advance(r, rx, 2);
            assert!(r.world.entities.movement_step(0, r.world.tick).is_some());
            for (i, n) in [(0, 66038), (1, 66102)] {
                let p = PositionBody::read_body(&f[&n].body).unwrap();
                r.world
                    .entities
                    .set_position(i, Position { x: p.x, y: p.y });
            }
            r.world.entities.set_ability_ranks(0, [3, 5, 1]);
            r.world.practice_reset_cooldowns(1).unwrap();
            let mut other = watch_from(r, 1);
            for seat in [0, 1] {
                r.visible[seat].extend([1, 2]);
            }
            let request = RequestPointAbilityBody {
                coordinates: play.coordinates,
                selector: play.selector,
            };
            r.receive(0, 0, request.encode_padded()).unwrap();
            let mut sent = advance(r, rx, 1);
            assert!(sent.iter().any(|m| m.is(Opcode::PlayPointAbility)));
            sent.extend(advance(r, rx, 2 * TICK_HZ - 1));
            let mut peer = vec![];
            while let Ok(batch) = other.try_recv() {
                peer.extend(batch.into_records());
            }
            let mut anchor = PositionBody::read_body(&f[&66038].body).unwrap();
            anchor.actor = 1500;
            let mut timer = recovery(&f[&66300]).unwrap();
            timer.owner = 1500;
            for messages in [&sent, &peer] {
                assert_eq!(
                    messages
                        .iter()
                        .filter(|m| m.is(Opcode::PlayPointAbility))
                        .count(),
                    1
                );
                let start = messages
                    .iter()
                    .position(|m| m.is(Opcode::PlayPointAbility))
                    .unwrap();
                assert!(messages[start - 1].is(Opcode::StopActor));
                assert_eq!(
                    PlayPointAbilityBody::read_body(&messages[start].body).unwrap(),
                    PlayPointAbilityBody {
                        actor: 1500,
                        ..play
                    }
                );
                assert_eq!(
                    PositionBody::read_body(&messages[start + 1].body).unwrap(),
                    anchor
                );
                assert!(marker(&messages[start + 2], BuffDefinition::Revealed).is_some());
                assert_dash(messages, &f, 66182);
                let pair = assert_pair(messages, 1501, 66295);
                for (at, source, target) in [(pair - 2, 1501, 1500), (pair - 1, 1500, 1501)] {
                    let sight =
                        marker(&messages[at], BuffDefinition::RevealToBestowersTeam).unwrap();
                    assert_eq!((sight.source, sight.target), (source, target));
                }
                assert!(cancels(&messages[pair + 4], cost));
                assert_eq!(recovery(&messages[pair + 5]), Some(timer));
                assert!(!messages.iter().any(|m| cancels(m, positive)));
            }
            assert_eq!(speed_stacks(r), 1);
        },
    );
}

#[tokio::test]
async fn four_stack_scan_passes_a_minion_but_strikes_it_before_the_slowed_hero() {
    let f = trace();
    aral(EntityTemplate::Alpha, |r, rx| {
        let i = lane(r, rx, 6);
        let [positive, cost] = four_stacks(r, rx);
        let victim = u32::from(wire_id(r.world.entities[i].id));
        declare_victim(r, i, 52);
        aim(r, 2, 9.);
        let mut sent = vec![];
        for _ in 0..2 * TICK_HZ {
            place_minion(r, i);
            sent.extend(advance(r, rx, 1));
            if sent.iter().any(|m| recovery(m).is_some()) {
                break;
            }
        }
        let fire = sent
            .iter()
            .position(|m| directed(m).is_some())
            .expect("directed scan");
        let shot = directed(&sent[fire]).unwrap();
        let original = directed(&f[&27924]).unwrap();
        assert_eq!(
            (shot.profile_word, shot.operand),
            (original.profile_word, original.operand)
        );
        let scan = marker(&sent[fire + 1], SCAN).unwrap();
        let dash = sent
            .iter()
            .position(|m| {
                m.is(Opcode::PlayTargetAbility)
                    && PlayTargetAbilityBody::read_body(&m.body)
                        .is_ok_and(|p| p.selector == 3 && p.target == 1501)
            })
            .unwrap();
        assert!(dash > fire);
        assert_eq!(sent[dash + 1].opcode, f[&27954].opcode);
        assert!(marker(&sent[dash + 2], BuffDefinition::Revealed).is_some());
        assert!(marker(&sent[dash + 3], BuffDefinition::GloballyVisible).is_some());
        assert!(cancels(&sent[dash + 4], scan.instance));
        let slow = sent
            .iter()
            .filter_map(|m| marker(m, SLOW))
            .collect::<Vec<_>>();
        assert_eq!(slow.len(), 1);
        assert_eq!((slow[0].source, slow[0].target), (1500, 1501));
        assert!(sent.iter().any(|m| end(m, shot.projectile).is_some()));
        let thrust = sent
            .iter()
            .position(|m| marker(m, THRUSTER).is_some())
            .unwrap();
        let motion = sent[thrust + 1].forced_move().unwrap();
        let anchor = PositionBody::read_body(&sent[thrust + 2].body).unwrap();
        assert_eq!((anchor.actor, anchor.x, anchor.y), (1500, 0., 4.));
        assert!((motion.destination[0] - 6.).abs() < 0.01);
        assert!((motion.speed - 30.).abs() < 0.01);
        let pair = assert_pair(&sent, victim, 28050);
        let hero = sent
            .iter()
            .position(|m| {
                impact(m).is_some_and(|p| p.target == 1501 && p.source == 1500 && p.word == 74)
            })
            .unwrap();
        let release = sent.iter().position(|m| cancels(m, cost)).unwrap();
        assert!(pair < hero && hero < release);
        let mut timer = recovery(&f[&28096]).unwrap();
        timer.owner = 1500;
        assert_eq!(recovery(&sent[release + 1]), Some(timer));
        assert_eq!(speed_stacks(r), 4);
        assert!(!sent.iter().any(|m| cancels(m, positive)));
        let live = snapshot(r);
        assert!(
            live.iter()
                .any(|m| grant(m).is_some_and(|b| b.prefix.instance == positive))
        );
        assert!(
            !live
                .iter()
                .any(|m| grant(m).is_some_and(|b| b.prefix.instance == cost))
        );
    });
}

#[tokio::test]
async fn a_strike_already_in_flight_uses_zero_stacks_after_reboot() {
    let f = trace();
    aral(EntityTemplate::Alpha, |r, rx| {
        let i = lane(r, rx, 8);
        let [positive, cost] = four_stacks(r, rx);
        let victim = u32::from(wire_id(r.world.entities[i].id));
        declare_victim(r, i, 52);
        aim(r, 3, 9.);
        let mut sent = vec![];
        for _ in 0..2 * TICK_HZ {
            place_minion(r, i);
            // #55872..75. At 56 HP the second heal is capped by the
            // health at the start of this strike, before weapon damage.
            r.world.entities.set_hp(i, 56.);
            let frame = advance(r, rx, 1);
            if frame.iter().any(|m| marker(m, SLOW).is_some()) {
                r.world.entities.set_hp(0, 1.);
                r.world.entities.set_position(1, Position { x: 1., y: 4. });
                r.world.command(2, Command::Attack(1)).unwrap();
            }
            let done = frame.iter().any(|m| recovery(m).is_some());
            sent.extend(frame);
            if done {
                break;
            }
        }
        let reboot = sent
            .iter()
            .position(|m| m.is(Opcode::ActorUndead))
            .expect("Reboot");
        assert!(cancels(&sent[reboot + 2], positive));
        assert!(cancels(&sent[reboot + 4], cost));
        let pair = assert_pair(&sent, victim, 55872);
        assert!(pair > reboot);
        assert_eq!(speed_stacks(r), 0);
        let mut expected = recovery(&f[&55912]).unwrap();
        expected.owner = 1500;
        assert_eq!(sent.iter().find_map(recovery), Some(expected));
    });
}

#[tokio::test]
async fn unstacked_minion_receives_only_the_base_bonus_weapon_and_crystal_terms() {
    aral(EntityTemplate::Alpha, |r, rx| {
        let i = lane(r, rx, 5);
        let victim = u32::from(wire_id(r.world.entities[i].id));
        declare_victim(r, i, 52);
        aim(r, 2, 9.);
        let mut sent = Vec::new();
        for _ in 0..2 * TICK_HZ {
            place_minion(r, i);
            sent.extend(advance(r, rx, 1));
            if sent.iter().any(|m| recovery(m).is_some()) {
                break;
            }
        }
        assert_pair(&sent, victim, 23684);
        assert_eq!(speed_stacks(r), 0);
    });
}

#[tokio::test]
async fn tower_contact_repeats_aggro_without_lifesteal_or_a_second_reveal() {
    let f = trace();
    aral(EntityTemplate::Alpha, |r, rx| {
        lane(r, rx, 8);
        four_stacks(r, rx);
        let tower = r
            .world
            .entities
            .iter()
            .position(|e| u32::from(wire_id(e.id)) == 2015)
            .unwrap();
        let slot = r
            .world
            .aral_structure_slot(r.world.entities[tower].id)
            .unwrap();
        declare_victim(r, tower, slot);
        let origin = PositionBody::read_body(&f[&43076].body).unwrap();
        let play = PlayPointAbilityBody::read_exact_or_padded(&f[&42954].body).unwrap();
        r.world.entities.set_position(
            0,
            Position {
                x: origin.x,
                y: origin.y,
            },
        );
        r.world.entities.set_position(1, Position { x: 45., y: 2. });
        r.world.entities.set_ability_ranks(0, [3, 4, 0]);
        r.world.practice_reset_cooldowns(1).unwrap();
        let request = RequestPointAbilityBody {
            coordinates: play.coordinates,
            selector: play.selector,
        };
        r.receive(0, 0, request.encode_padded()).unwrap();
        let sent = advance(r, rx, 2 * TICK_HZ);
        let slow = sent
            .iter()
            .find_map(|m| marker(m, SLOW))
            .expect("tower slow");
        assert_eq!((slow.target, slow.source), (2015, 1500));
        assert_dash(&sent, &f, 43080);
        let at = sent
            .iter()
            .position(|m| impact(m).is_some_and(|p| p.target == 2015 && p.source == 1500))
            .expect("tower strike");
        for offset in [0, 2] {
            let mut sample = impact(&f[&(43126 + offset)]).unwrap();
            sample.source = 1500;
            assert_eq!(
                impact(&sent[at + offset]),
                Some(sample),
                "#{}",
                43126 + offset
            );
            let aggro = marker(
                &sent[at + offset + 1],
                BuffDefinition::TurretAttackableTarget,
            )
            .unwrap();
            assert_eq!((aggro.source, aggro.target), (2015, 1500));
        }
        let sight = marker(&sent[at - 1], BuffDefinition::RevealToBestowersTeam).unwrap();
        assert_eq!((sight.source, sight.target), (1500, 2015));
    });
}

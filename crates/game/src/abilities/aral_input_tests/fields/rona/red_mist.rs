//! ARAL 04. Reconstruct requests from the recorded plays and use the
//! original Ardan's level and Light Armor for #25480 and #25946.
use super::*;
use halcyon_protocol::{
    ActorResource, AttributeChange, BuffChange, LevelUpBody, ModifyCooldownBody,
    PlayTargetAbilityBody,
};
use halcyon_sim::{ActorVitals, BasicItem, Command, NativeItemStat};

type Samples = BTreeMap<usize, Message>;
const HALF: u64 = TICK_HZ / 2;

fn samples() -> Samples {
    fixtures::indexed(include_str!(
        "../../../../modes/aral/fixtures/rona_red_mist.tsv"
    ))
    .map(|(_, n, message)| (n, message))
    .collect()
}

fn request(sample: &Message, target: u32) -> Message {
    let play = PlayTargetAbilityBody::read_exact_or_padded(&sample.body).unwrap();
    RequestTargetAbilityBody {
        target,
        selector: play.selector,
    }
    .encode_padded()
}

fn cooldown(sample: &Message) -> ModifyCooldownBody {
    ModifyCooldownBody::read_exact_or_padded(&sample.body).unwrap()
}

fn timer(sample: &Message) -> Message {
    let mut cd = cooldown(sample);
    cd.owner = 1500;
    cd.encode_padded()
}

fn change(sample: &Message) -> ResourceChange {
    let mut value = ResourceChange::read(sample).unwrap();
    value.actor = 1500;
    value
}

fn rage(m: &Message) -> Option<ResourceChange> {
    ResourceChange::read(m)
        .filter(|r| r.actor == 1500 && r.resource() == ActorResource::SecondaryResource)
}

fn impact(m: &Message) -> ImpactBody {
    ImpactBody::read_body(&m.body).unwrap()
}

#[test]
fn recording_reconstructs_the_six_channels_from_grants_levels_and_attribute_changes() {
    let f = samples();
    let mut rank = 0;
    let mut growth = BTreeMap::<u32, u32>::new();
    let (mut weapon, mut armor, mut cdr) = (0_f32, 0_f32, 0_f32);
    let (mut payments, mut layers) = (Vec::new(), Vec::new());
    let (mut partial, mut complete, mut cleared) = (0, 0, 0);
    let mut snapshot = 0.;
    let mut tail = false;
    let mut duration = None;
    for (&n, m) in &f {
        if let Some(change) = AttributeChange::read(m) {
            match (
                change.actor,
                NativeItemStat::try_from(change.index).unwrap(),
            ) {
                (1500, NativeItemStat::Armor) => armor += change.value,
                (1501, NativeItemStat::WeaponPower) => weapon += change.value,
                (1501, NativeItemStat::CooldownSpeed) => cdr += change.value,
                _ => panic!("unrecognized stat #{n}"),
            }
        } else if m.is(Opcode::LevelUp) {
            let grant = LevelUpBody::read_exact_or_padded(&m.body).unwrap();
            *growth.entry(grant.actor).or_default() += grant.operand;
        } else if m.is(Opcode::GrantAbility) {
            rank += 1;
        } else if m.is(Opcode::PlayTargetAbility) {
            if PlayTargetAbilityBody::read_exact_or_padded(&m.body)
                .unwrap()
                .selector
                == 2
            {
                payments.push(0);
                layers.push(0);
                tail = false;
            }
        } else if m.is(Opcode::ModifyCooldown) {
            let cd = cooldown(m);
            if cd.key == cooldown(&f[&25929]).key {
                assert_eq!(cd.value, 12.5 * (1. - cdr));
            } else {
                assert_eq!(cd, cooldown(&f[&25361]));
            }
        } else if m
            .buff_mutation()
            .is_some_and(|b| b.change == BuffChange::Duration(1.))
        {
            snapshot = weapon;
            tail = true;
            duration = None;
        } else if let Some(r) = ResourceChange::read(m) {
            match r.resource() {
                ActorResource::SecondaryResource => {
                    snapshot = weapon;
                    if r.set_mode == 1 {
                        assert!(tail);
                        assert_eq!(r.value, 0.);
                        cleared += 1;
                        tail = false;
                    } else {
                        assert_eq!(r.value, -12.5);
                        *payments.last_mut().unwrap() += 1;
                    }
                }
                ActorResource::FortifiedHealth => {
                    assert_eq!(r.value, rank as f32 * 50.);
                    *layers.last_mut().unwrap() += 1;
                }
                _ => panic!("unexpected resource #{n}"),
            }
        } else if m.is(Opcode::HealthImpact) {
            let b = impact(m);
            let levels = growth.get(&b.target).copied().unwrap_or(0) as f32;
            let (defense, scale) = match b.target {
                1500 => (35. + 5.91 * (3. + levels) + armor, 1.),
                2006 | 2007 => (32. + 13. * levels, 1.),
                2001 => (0., 1.),
                5891 | 5875 | 5846 | 9548 | 9939 | 10409 => (0., 0.5),
                _ => panic!("unknown target #{n}"),
            };
            let dps = [250., 350., 450.][rank - 1] + 1.7 * snapshot;
            let seconds = -b.operand * (1. + defense / 100.) / (dps * scale);
            if tail {
                assert!(seconds > 0. && seconds < 0.5);
                assert!((seconds - *duration.get_or_insert(seconds)).abs() < 0.000001);
                partial += 1;
            } else {
                assert!((seconds - 0.5).abs() < 0.000001, "#{n} {seconds}");
                complete += 1;
            }
        }
    }
    assert_eq!(payments, [5, 8, 4, 5, 9, 10]);
    assert_eq!(layers, [4, 6, 3, 4, 6, 7]);
    assert_eq!((cleared, complete, partial), (4, 44, 7));
}

fn mist(hits: &[Message], sample: &Message) -> Vec<ImpactBody> {
    let sample = impact(sample);
    super::hits(hits, 1501)
        .into_iter()
        .filter(|b| (b.word, b.byte, b.flag) == (sample.word, sample.byte, sample.flag))
        .collect()
}

struct Active {
    start: u64,
    channel: u32,
    fort: u32,
}

pub(super) fn prepare(r: &mut Room, rx: &mut mpsc::Receiver<Delivery>, rank: u8) {
    r.world.entities.set_ability_ranks(0, [1, 1, rank]);
    let home = r.world.entities.position(3);
    r.world.entities.set_position(1, home);
    r.world.purchase(2, BasicItem::LightArmor).unwrap();
    for level in 4..7 {
        let xp = r.world.native_xp_required(level).unwrap();
        r.world.award_mode_pace(0, xp);
    }
    let armor = r.world.hero_stat_layers(1);
    assert!(
        (armor.armor + armor.armor_bonus - 95.46).abs() < 0.001,
        "{armor:?}"
    );
    let point = Position { x: 1.5, y: 4. };
    r.world.entities.set_position(1, point);
    r.world.entities.set_vitals(
        1,
        ActorVitals {
            hp: 10000.,
            max_hp: 10000.,
            energy: 0.,
            max_energy: 0.,
        },
    );
    r.world.command(1, Command::Attack(2)).unwrap();
    for _ in 0..400 {
        advance(r, rx, 1);
        if r.world.kit_resource(1) >= 60. {
            break;
        }
    }
    r.world.command(1, Command::Stop).unwrap();
    assert_eq!(r.world.kit_resource(1), 64.);
    r.world.entities.set_position(0, Position { x: 0., y: 4. });
    r.world.entities.set_position(1, point);
}

fn open(r: &mut Room, rx: &mut mpsc::Receiver<Delivery>, f: &Samples, rank: u8) -> Active {
    prepare(r, rx, rank);
    let (start, stack) = match rank {
        1 => (25358, 25366),
        2 => (50770, 50777),
        3 => (60021, 60027),
        _ => unreachable!(),
    };
    r.world.entities[0].item_stats.cooldown = AttributeChange::read(&f[&2016]).unwrap().value;
    let cmd = request(&f[&start], u32::MAX);
    assert!(r.receive(0, 0, cmd).unwrap().is_empty());
    let mut sent = Vec::new();
    for _ in 0..8 {
        sent.extend(advance(r, rx, 1));
        if r.world.rona_whirlwind_active(1) {
            break;
        }
    }
    assert!(r.world.rona_whirlwind_active(1), "{sent:?}");
    assert!(mist(&sent, &f[&25480]).is_empty());
    let plays: Vec<_> = sent
        .iter()
        .filter(|m| m.is(Opcode::PlayTargetAbility))
        .collect();
    assert_eq!(plays, [&Message::ability_target_used(1500, u32::MAX, 2)]);
    let at = sent.iter().position(|m| m == plays[0]).unwrap();
    check_contact(&sent[at + 1], &f[&(start + 1)], 1500);
    check_contact(&sent[at + 2], &f[&(start + 2)], 1500);
    assert_eq!(sent[at + 3], timer(&f[&(start + 3)]));
    check_contact(&sent[at + 4], &f[&(start + 4)], 1500);
    let channel = grant(&sent[at + 2]).unwrap().prefix.instance;
    let fort = grant(&sent[at + 4]).unwrap().prefix.instance;
    let frames: Vec<_> = sent
        .iter()
        .filter(|m| {
            m.buff_stack().is_some_and(|s| s.instance == fort)
                || ResourceChange::read(m).is_some_and(|a| {
                    a.actor == 1500
                        && matches!(
                            a.resource(),
                            ActorResource::FortifiedHealth | ActorResource::SecondaryResource
                        )
                })
        })
        .collect();
    assert_eq!(frames.len(), 4, "{frames:?}");
    assert_eq!(
        ResourceChange::read(frames[0]),
        Some(change(&f[&(start + 5)]))
    );
    assert_eq!(
        frames[1].buff_stack().unwrap().count,
        f[&stack].buff_stack().unwrap().count
    );
    assert_eq!(
        ResourceChange::read(frames[2]),
        Some(change(&f[&(stack + 1)]))
    );
    assert_eq!(rage(frames[3]), Some(change(&f[&(stack + 2)])));
    assert_eq!(r.world.kit_resource(1), 51.5);
    assert_eq!(r.world.actor_cooldowns(1).unwrap()[2], r.world.tick);
    Active {
        start: r.world.tick,
        channel,
        fort,
    }
}

fn close(sent: &[Message], active: &Active, expected: &Message) -> usize {
    let end = sent
        .iter()
        .position(|m| {
            m.buff_mutation()
                .is_some_and(|b| b.instance == active.channel && b.change == BuffChange::Cancel)
        })
        .unwrap_or_else(|| panic!("missing Red Mist cancellation: {sent:?}"));
    assert_eq!(sent[end + 1], timer(expected));
    let tail = sent[end + 2].buff_mutation().unwrap();
    assert_eq!(
        (tail.instance, tail.change),
        (active.fort, BuffChange::Duration(1.))
    );
    assert_eq!(sent.iter().filter(|m| **m == timer(expected)).count(), 1);
    end
}

#[tokio::test]
async fn natural_end_pays_before_the_first_pulse_and_clears_before_the_final_hit() {
    let f = samples();
    aral_with_opponent(
        EntityTemplate::Rona,
        Some(EntityTemplate::Ardan),
        |r, rx| {
            let active = open(r, rx, &f, 1);
            for step in 1..=5 {
                let quiet = advance(r, rx, HALF - 1);
                assert!(mist(&quiet, &f[&25480]).is_empty());
                assert!(quiet.iter().all(|m| rage(m).is_none()));
                let sent = advance(r, rx, 1);
                assert_eq!(r.world.tick, active.start + step * HALF);
                let hits = mist(&sent, &f[&25480]);
                assert_eq!(hits.len(), 1, "{step} {sent:?}");
                let hit = hits[0];
                assert!(
                    (hit.operand - impact(&f[&25480]).operand).abs() < 0.001,
                    "{hit:?}"
                );
                let changes: Vec<_> = sent.iter().filter_map(rage).collect();
                if step < 5 {
                    assert_eq!(changes, [change(&f[&25473])]);
                } else {
                    assert_eq!(changes, [change(&f[&25937])]);
                    let end = close(&sent, &active, &f[&25929]);
                    let reset = sent.iter().position(|m| rage(m).is_some()).unwrap();
                    let last = sent
                        .iter()
                        .position(|m| m.is(Opcode::HealthImpact) && impact(m) == hit)
                        .unwrap();
                    assert!(end < reset && reset < last);
                }
                let stacks: Vec<_> = sent
                    .iter()
                    .filter_map(Message::buff_stack)
                    .filter(|s| s.instance == active.fort)
                    .map(|s| s.count)
                    .collect();
                let expected = match step {
                    2 => vec![3],
                    4 => vec![4],
                    _ => vec![],
                };
                assert_eq!(stacks, expected);
            }
            assert_eq!(r.world.kit_resource(1), 0.);
            assert_eq!(r.world.actor_cooldowns(1).unwrap()[2], r.world.tick + 213);
            assert_eq!(r.world.rona_whirlwind_buffs(1), Some((4, Some(1.))));
            let rest = advance(r, rx, TICK_HZ + 1);
            assert!(r.world.rona_whirlwind_buffs(1).is_none());
            assert!(
                !rest
                    .iter()
                    .filter_map(Message::buff_mutation)
                    .any(|b| b.instance == active.fort)
            );
            assert!(mist(&rest, &f[&25480]).is_empty());
        },
    );
}

#[tokio::test]
async fn delayed_exhaustion_sends_fraction_reset_and_paid_hit_in_order() {
    let f = samples();
    aral_with_opponent(
        EntityTemplate::Rona,
        Some(EntityTemplate::Ardan),
        |r, rx| {
            let active = open(r, rx, &f, 3);
            let early = advance(r, rx, 5 * HALF - 1);
            assert_eq!(mist(&early, &f[&71838]).len(), 4);
            // Skip two simulation ticks to exercise the nonzero remainder
            // path. The recording's own fraction is not a multiple of 50 ms.
            r.world.tick += 2;
            r.world.entities[0].item_stats.cooldown =
                AttributeChange::read(&f[&61998]).unwrap().value;
            let sent = advance(r, rx, 1);
            let end = close(&sent, &active, &f[&71812]);
            let reset = sent
                .iter()
                .position(|m| rage(m) == Some(change(&f[&71828])))
                .unwrap();
            assert!(end < reset);
            let partial = mist(&sent[end..reset], &f[&71820]);
            let full = mist(&sent[reset..], &f[&71838]);
            assert_eq!((partial.len(), full.len()), (1, 1), "{sent:?}");
            assert!((partial[0].operand * 5. - full[0].operand).abs() < 0.001);
            assert_eq!(
                r.world.actor_cooldowns(1).unwrap()[2],
                r.world.tick + 10 * TICK_HZ
            );
        },
    );
}

#[tokio::test]
async fn explicit_cancel_and_switch_to_b_settle_only_the_elapsed_fraction() {
    let f = samples();
    for (rank, input, ending) in [(2, 51087, 51090), (3, 60275, 60280)] {
        aral_with_opponent(
            EntityTemplate::Rona,
            Some(EntityTemplate::Ardan),
            |r, rx| {
                let active = open(r, rx, &f, rank);
                let pulsed = advance(r, rx, HALF + 3);
                let full = mist(&pulsed, &f[&25480]);
                assert_eq!(full.len(), 1);
                let rage_before = r.world.kit_resource(1);
                let target = if rank == 2 { u32::MAX } else { 1501 };
                let cmd = request(&f[&input], target);
                let reply = r.receive(0, 0, cmd.clone()).unwrap();
                let mut sent = Vec::new();
                while let Ok(batch) = rx.try_recv() {
                    sent.extend(batch.into_records());
                }
                sent.extend(reply);
                for _ in 0..6 {
                    if !r.world.rona_whirlwind_active(1) {
                        break;
                    }
                    sent.extend(advance(r, rx, 1));
                }
                assert!(!r.world.rona_whirlwind_active(1));
                let elapsed = r.world.tick - active.start - HALF;
                assert!(elapsed > 0 && elapsed < HALF);
                if rank == 2 {
                    assert!(r.receive(0, 0, cmd).unwrap().is_empty());
                }
                sent.extend(advance(r, rx, HALF + 1));
                let end = close(&sent, &active, &f[&ending]);
                let play = PlayTargetAbilityBody::read_exact_or_padded(&f[&input].body).unwrap();
                assert!(sent[..end].contains(&Message::ability_target_used(
                    1500,
                    target,
                    play.selector
                )));
                let tail = mist(&sent[end..], &f[&25480]);
                assert_eq!(tail.len(), 1, "{sent:?}");
                assert!(
                    (tail[0].operand - full[0].operand * elapsed as f32 / HALF as f32).abs()
                        < 0.001
                );
                assert!(
                    sent.iter()
                        .filter_map(rage)
                        .all(|r| r.set_mode == 0 && r.value >= 0.)
                );
                assert_eq!(
                    r.world.kit_resource(1),
                    rage_before + if rank == 2 { 0. } else { 5. }
                );
            },
        );
    }
}

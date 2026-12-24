//! ARAL 00. The first two instances own the timers. Reapplying at four
//! stacks still creates two compact declarations, with no extra speed.
use super::*;
use halcyon_protocol::{BuffChange, GrantAbilityBody, ItemGrantBody};
use halcyon_sim::SimBuffKind;
use std::collections::BTreeSet;
use std::num::NonZeroU8;

const TALENT: &str = "Talent_Alpha_CoreOverclock";
const POSITIVE: BuffDefinition = BuffDefinition::AlphaCoreOverloadStacksBuff;
const COST: BuffDefinition = BuffDefinition::AlphaCoreOverloadStacksDebuff;

fn trace() -> BTreeMap<usize, Message> {
    fixtures::indexed(include_str!(
        "../../../../modes/aral/fixtures/alpha_overload.tsv"
    ))
    .map(|(game, n, msg)| {
        assert_eq!(game, 0);
        (n, msg)
    })
    .collect()
}

fn speed(m: &Message) -> Option<AttributeChange> {
    AttributeChange::read(m).filter(|a| a.source == u32::MAX && a.index == 15 && a.layer == 1)
}

fn overload(m: &Message) -> Option<BuffApplication<'_>> {
    grant(m).filter(|b| [POSITIVE.as_raw(), COST.as_raw()].contains(&b.prefix.definition))
}

pub(super) fn impact(m: &Message) -> Option<ImpactBody> {
    m.is(Opcode::HealthImpact)
        .then(|| ImpactBody::read_body(&m.body).unwrap())
}

#[test]
fn all_seventy_one_charges_balance_their_ten_speed_removals() {
    let f = trace();
    let talent = grant(&f[&3084]).unwrap();
    assert_eq!(
        Some(talent.prefix.definition),
        halcyon_data::talent_buff_definition(TALENT)
    );
    assert_eq!(talent.extras.unwrap().words[2], 20);
    let bonus = AttributeChange::read(&f[&3085]).unwrap();
    assert_eq!(
        (bonus.actor, bonus.index, bonus.layer, bonus.value),
        (1501, 4, 2, 0.24)
    );
    let per = speed(&f[&5710]).unwrap();
    assert_eq!((per.actor, per.value, per.set_mode), (1501, 0.15, 0));
    let mut instances = BTreeSet::new();
    let (mut stacks, mut gains, mut capped, mut losses) = (0, 0, 0, 0);
    for (&n, message) in &f {
        if let Some(change) = speed(message) {
            if change.value < 0. {
                assert_eq!(
                    change,
                    AttributeChange {
                        value: -per.value * stacks as f32,
                        ..per
                    },
                    "#{n}"
                );
                stacks = 0;
                losses += 1;
            }
        } else if let Some(app) = overload(message) {
            let p = app.prefix;
            assert_eq!((p.target, p.source, app.extras), (1501, 1501, None));
            assert_eq!(p.duration_bits, BuffPrefix::truncated_duration_bits(8.));
            assert!(instances.insert(p.instance));
            if p.definition == POSITIVE.as_raw() {
                let mut next = n + 1;
                if stacks < 4 {
                    assert_eq!(speed(&f[&next]), Some(per));
                    next += 1;
                    gains += 1;
                    stacks += 1;
                } else {
                    capped += 1;
                }
                assert_eq!(
                    overload(&f[&next]).unwrap().prefix.definition,
                    COST.as_raw()
                );
            }
        }
    }
    assert_eq!(
        (instances.len(), gains, capped, losses, stacks),
        (142, 32, 39, 10, 0)
    );
    for (first, start) in [(8423, 11794), (82294, 88965)] {
        let old = overload(&f[&first]).unwrap().prefix;
        let cancel = f[&(start + 2)].buff_mutation().unwrap();
        assert_eq!(
            (cancel.instance, cancel.change),
            (old.instance, BuffChange::Cancel)
        );
    }
}

#[test]
fn every_identified_healing_contact_uses_weapon_power_before_breaking_point() {
    let f = trace();
    let mut stacks = 0;
    let mut anchor = None;
    let mut rank = 0;
    let mut bonus = 0.;
    let mut weapon = None;
    let (mut heroes, mut towers, mut minions, mut changes) = (0, 0, 0, 0);
    let mut missing_contact = Vec::new();
    for (&n, m) in &f {
        if m.is(Opcode::GrantAbility) {
            let point = GrantAbilityBody::read_exact_or_padded(&m.body).unwrap();
            assert_eq!((point.actor, point.operand), (1501, 1));
            rank += 1;
        }
        if let Some(change) = AttributeChange::read(m)
            && (change.actor, change.index, change.layer) == (1501, 4, 1)
        {
            bonus += change.value;
        }
        if let Some(hit) = impact(m)
            && hit.source == 1501
            && hit.operand < 0.
            && matches!(hit.word, 5 | 15)
        {
            weapon = Some((n, hit.target, bonus));
        }
        if let Some(b) = overload(m)
            && b.prefix.definition == POSITIVE.as_raw()
        {
            anchor.get_or_insert(b.prefix.instance);
            stacks = (stacks + 1).min(4);
        }
        if speed(m).is_some_and(|s| s.value < 0.) {
            stacks = 0;
            anchor = None;
        }
        let Some(refresh) = m
            .buff_mutation()
            .filter(|b| b.change == BuffChange::Duration(8.) && Some(b.instance) == anchor)
        else {
            continue;
        };
        assert_eq!(refresh.target, 1501);
        if matches!(n, 88532 | 88822) {
            // The last two renewals occur during Termination.
            assert!(impact(&f[&(n - 1)]).is_none());
            continue;
        }
        let heal = impact(&f[&(n - 1)]).unwrap();
        assert_eq!((heal.source, heal.target, heal.word), (1501, 1501, 5));
        let Some((_, victim, opening)) = weapon.take().filter(|(at, _, _)| n - at <= 8) else {
            // Only a cooldown and heal are observable on these three ticks.
            assert!(f[&(n - 2)].is(Opcode::ModifyCooldown));
            missing_contact.push(n);
            continue;
        };
        let scale = match victim {
            1502 | 1504 | 1505 => {
                heroes += 1;
                1.
            }
            2014 | 2015 => {
                towers += 1;
                1.
            }
            _ => {
                minions += 1;
                0.25
            }
        };
        changes += usize::from(opening != bonus);
        let base = [0., 7., 8., 9., 10., 12.][rank];
        let expected = (base + opening * 0.03) * stacks as f32 * scale;
        assert_eq!(heal.operand.to_bits(), expected.to_bits(), "#{n}");
    }
    assert_eq!((heroes, towers, minions, changes), (114, 10, 62, 18));
    assert_eq!(missing_contact, [41235, 41644, 43674]);
}

pub(super) fn setup(r: &mut Room, talent: bool) {
    r.world
        .set_named_talent(
            1,
            talent.then(|| (TALENT, NonZeroU8::new(20).unwrap())),
            GameData::builtin(),
        )
        .unwrap();
    r.world.entities.set_ability_ranks(0, [1, 5, 2]);
    r.world.entities.set_max_hp(1, 50_000.);
    r.world.entities.set_hp(1, 50_000.);
    equip(r, BasicItem::BarbedNeedle);
    r.world.entities.set_hp(0, 500.);
}

pub(super) fn charge(r: &mut Room, rx: &mut mpsc::Receiver<Delivery>) -> Vec<Message> {
    charge_target(r, rx, 1501)
}

fn charge_target(r: &mut Room, rx: &mut mpsc::Receiver<Delivery>, target: u32) -> Vec<Message> {
    r.world.practice_reset_cooldowns(1).unwrap();
    let request = RequestTargetAbilityBody {
        target,
        selector: 1,
    }
    .encode_padded();
    r.receive(0, 0, request).unwrap();
    let mut sent = vec![];
    for _ in 0..TICK_HZ {
        sent.extend(advance(r, rx, 1));
        if sent.iter().any(|m| overload(m).is_some()) {
            r.world.command(1, Command::Stop).unwrap();
            return sent;
        }
    }
    panic!("Core Charge did not land: {sent:?}");
}

#[tokio::test]
async fn charge_on_lethal_lane_minion_keeps_crystal_vamp_and_splash_then_heals_on_repeat() {
    let f = trace();
    aral(EntityTemplate::Alpha, |r, rx| {
        r.world.entities.set_level(0, 4);
        setup(r, true);
        equip(r, BasicItem::HeavySteel);
        r.world.tick = 15 * TICK_HZ - 1;
        advance(r, rx, 3 * TICK_HZ + 1);
        for (n, item) in [
            (3564, BasicItem::HeavySteel),
            (3582, BasicItem::BarbedNeedle),
        ] {
            let observed = ItemGrantBody::read_exact_or_padded(&f[&n].body).unwrap();
            assert_eq!((observed.actor, observed.item), (1501, item.template()));
        }
        r.world.entities.set_ability_ranks(0, [1, 3, 0]);
        r.world.entities.set_position(1, Position { x: 48., y: 2. });
        let mut victims = r
            .world
            .entities
            .iter()
            .enumerate()
            .filter(|(_, e)| e.kind == Kind::Minion && e.team == 1)
            .map(|(idx, _)| idx);
        let primary = victims.next().unwrap();
        let secondary = victims.next().unwrap();
        let ids = [primary, secondary].map(|idx| u32::from(wire_id(r.world.entities[idx].id)));
        let original = |n| impact(&f[&n]).unwrap();
        let position = Position { x: 2., y: 4. };
        for (i, idx) in [primary, secondary].into_iter().enumerate() {
            r.world.entities.set_position(idx, position);
            r.world.entities.set_order(idx, Command::Stop);
            declare_victim(r, idx, 52 + i as u8);
        }
        // #8420 independently bounds the primary HP. The larger weapon
        // operand and the following crystal operand both exceed this cap.
        r.world
            .entities
            .set_hp(primary, original(8420).operand / 0.1);
        let sent = charge_target(r, rx, ids[0]);
        let offset = sent.iter().position(|m| overload(m).is_some()).unwrap();
        for n in [8418, 8419, 8420, 8421, 8422, 8426, 8427] {
            let mut sample = original(n);
            if sample.source == 1501 {
                sample.source = 1500;
            }
            sample.target = match sample.target {
                4590 => ids[0],
                4537 => ids[1],
                1501 => 1500,
                _ => unreachable!(),
            };
            let m = &sent[offset + n - 8423];
            assert_eq!(impact(m), Some(sample), "#{n}");
        }
        advance(r, rx, TICK_HZ / 2);
        let idx = r
            .world
            .entities
            .gameplay_index(ids[1] - u32::from(wire_id(0)))
            .unwrap();
        r.world.entities.set_position(idx, position);
        r.world.entities.set_order(idx, Command::Stop);
        r.world.entities.set_hp(idx, original(9003).operand / 0.1);
        let repeated = charge_target(r, rx, ids[1]);
        let self_heal = repeated
            .iter()
            .filter_map(impact)
            .find(|p| p.source == 1500 && p.target == 1500 && p.operand < 10.)
            .unwrap();
        assert_eq!(
            self_heal.operand.to_bits(),
            original(9000).operand.to_bits()
        );
    });
}

pub(super) fn grant_ids(messages: &[Message]) -> [u32; 2] {
    let pair = messages
        .iter()
        .filter_map(overload)
        .map(|b| b.prefix)
        .collect::<Vec<_>>();
    assert_eq!(pair.len(), 2, "{pair:?}");
    assert_eq!(
        [pair[0].definition, pair[1].definition],
        [POSITIVE.as_raw(), COST.as_raw()]
    );
    [pair[0].instance, pair[1].instance]
}

pub(super) fn snapshot(r: &Room) -> Vec<Message> {
    r.ability_wire
        .reconnect_frames(&r.world, &r.scene_views[0], 0)
}

#[tokio::test]
async fn overclock_reapplies_at_cap_and_expires_as_one_four_stack_grant() {
    let f = trace();
    let mut expected = speed(&f[&9007]).unwrap();
    expected.actor = 1500;
    aral_with_opponent(
        EntityTemplate::Alpha,
        Some(EntityTemplate::Varya),
        |r, rx| {
            setup(r, true);
            let baseline = r.world.hero_stat_layers(0).attack_speed_bonus;
            let mut first = [0; 2];
            let mut ids = BTreeSet::new();
            for attempt in 1..=5 {
                let sent = charge(r, rx);
                let pair = grant_ids(&sent);
                assert!(pair.into_iter().all(|id| ids.insert(id)));
                let offset = sent.iter().position(|m| overload(m).is_some()).unwrap();
                let change = sent.iter().filter_map(speed).collect::<Vec<_>>();
                if attempt <= 4 {
                    assert_eq!(change, [expected]);
                    assert_eq!(speed(&sent[offset + 1]), Some(expected));
                    assert!(overload(&sent[offset + 2]).is_some());
                } else {
                    assert!(change.is_empty());
                    assert!(overload(&sent[offset + 1]).is_some());
                }
                if attempt == 1 {
                    first = pair;
                } else {
                    // Compare the measured seven records before the positive
                    // grant, including the source of each of the three heals.
                    let live = &sent[offset - 7..offset];
                    for (msg, n) in live.iter().zip(8999..=9005) {
                        if let Some(mut recorded) = impact(&f[&n]) {
                            let actual = impact(msg).unwrap_or_else(|| panic!("#{n}: {sent:?}"));
                            recorded.source = if recorded.source == 1501 {
                                1500
                            } else {
                                u32::MAX
                            };
                            recorded.target = if recorded.target == 1501 { 1500 } else { 1501 };
                            assert_eq!(recorded.operand.signum(), actual.operand.signum());
                            recorded.operand = actual.operand;
                            assert_eq!(recorded, actual);
                        } else {
                            let update = msg.buff_mutation().unwrap();
                            assert_eq!(
                                (update.target, update.instance, update.change),
                                (1500, first[n - 9001], BuffChange::Duration(8.))
                            );
                        }
                    }
                }
                let total = expected.value * attempt.min(4) as f32;
                let (active, amount) = r
                    .world
                    .active_attack_speed_grant(1, SimBuffKind::AlphaCoreOverload)
                    .unwrap();
                assert_eq!((active.stacks, amount), (attempt.min(4), total));
                let resume = snapshot(r);
                assert_eq!(grant_ids(&resume), first);
                assert_eq!(
                    resume
                        .iter()
                        .filter_map(overload)
                        .map(|b| b.extras.unwrap().stacks)
                        .collect::<Vec<_>>(),
                    [active.stacks as u16; 2]
                );
                assert!(resume.iter().find_map(speed).is_none());
                assert_eq!(
                    opening_hero(&r.spawn_view(Some(0)), 1500).attack_speed_bonus,
                    baseline + total
                );
                advance(r, rx, TICK_HZ / 2);
            }
            let ending = advance(r, rx, 8 * TICK_HZ);
            let mut removal = speed(&f[&49911]).unwrap();
            removal.actor = 1500;
            assert_eq!(
                ending.iter().filter_map(speed).collect::<Vec<_>>(),
                [removal]
            );
            assert!(
                !ending
                    .iter()
                    .filter_map(|m| m.buff_mutation())
                    .any(|b| first.contains(&b.instance))
            );
            assert!(
                r.world
                    .active_attack_speed_grant(1, SimBuffKind::AlphaCoreOverload)
                    .is_none()
            );
            assert!(
                snapshot(r)
                    .iter()
                    .all(|m| overload(m).is_none() && speed(m).is_none())
            );
        },
    );
}

#[tokio::test]
async fn without_overclock_the_two_overload_timers_do_not_grant_attack_speed() {
    aral(EntityTemplate::Alpha, |r, rx| {
        setup(r, false);
        let initial = charge(r, rx);
        let first = grant_ids(&initial);
        let resume = snapshot(r);
        assert_eq!(grant_ids(&resume), first);
        assert!(
            initial
                .iter()
                .chain(&resume)
                .all(|msg| speed(msg).is_none())
        );
        assert!(
            r.world
                .active_attack_speed_grant(1, SimBuffKind::AlphaCoreOverload)
                .is_none()
        );
    });
}

fn lethal_hit(r: &mut Room, rx: &mut mpsc::Receiver<Delivery>) -> Vec<Message> {
    r.world.command(2, Command::Attack(1)).unwrap();
    for _ in 0..3 * TICK_HZ {
        r.world.entities.set_hp(0, 1.);
        let sent = advance(r, rx, 1);
        if r.world.entities.hp(0) <= 0.
            || matches!(
                r.world.alpha_reboot_timer(1),
                Some(halcyon_sim::AlphaRebootTimer::Rebooting { .. })
            )
        {
            r.world.command(2, Command::Stop).unwrap();
            return sent;
        }
    }
    panic!("enemy attack did not land");
}

fn basic(r: &mut Room, rx: &mut mpsc::Receiver<Delivery>) -> Vec<Message> {
    r.world.command(1, Command::Attack(2)).unwrap();
    for _ in 0..2 * TICK_HZ {
        let sent = advance(r, rx, 1);
        if let Some(at) = sent.iter().position(|m| {
            impact(m).is_some_and(|p| p.source == 1500 && p.target == 1501 && p.operand < 0.)
        }) {
            r.world.command(1, Command::Stop).unwrap();
            return sent[at..].to_vec();
        }
    }
    panic!("Alpha's basic did not land");
}

#[tokio::test]
async fn attack_refreshes_speed_but_only_termination_suppresses_the_hero_heal() {
    let f = trace();
    aral_with_opponent(
        EntityTemplate::Alpha,
        Some(EntityTemplate::Varya),
        |r, rx| {
            setup(r, true);
            for (n, item) in [
                (69194, BasicItem::Bonesaw),
                (69374, BasicItem::BreakingPoint),
                (69706, BasicItem::SerpentMask),
            ] {
                assert_eq!(
                    ItemGrantBody::read_exact_or_padded(&f[&n].body)
                        .unwrap()
                        .item,
                    item.template()
                );
                equip(r, item);
            }
            let first = grant_ids(&charge(r, rx));
            for _ in 0..3 {
                advance(r, rx, TICK_HZ / 2);
                charge(r, rx);
            }
            // Let the offensive stacks and armor shred expire. The
            // original four Core Overload stacks are still in force.
            advance(r, rx, 6 * TICK_HZ);
            let grant = |r: &Room| {
                r.world
                    .active_attack_speed_grant(1, SimBuffKind::AlphaCoreOverload)
                    .unwrap()
            };
            assert!(grant(r).0.remaining_seconds < 6.);
            let hit = basic(r, rx);
            let opcodes = |batch: &[Message]| batch.iter().map(|m| m.opcode).collect::<Vec<_>>();
            assert_eq!(
                opcodes(&hit[..11]),
                (88165..=88175).map(|n| f[&n].opcode).collect::<Vec<_>>()
            );
            assert_eq!(
                impact(&hit[7]).unwrap().operand,
                impact(&f[&88172]).unwrap().operand
            );
            assert_eq!(grant(r).0.remaining_seconds, 8.);
            assert_eq!(grant(r).1, 0.6);
            let last = |batch: &[Message]| {
                let mut it = batch
                    .iter()
                    .filter_map(|m| m.buff_mutation())
                    .filter(|m| first.contains(&m.instance));
                for id in first {
                    let update = it.next().unwrap();
                    assert_eq!(
                        (update.instance, update.change),
                        (id, BuffChange::Duration(8.))
                    );
                }
                assert!(it.next().is_none());
                assert!(batch.iter().filter_map(speed).next().is_none());
                assert!(
                    batch
                        .iter()
                        .filter_map(impact)
                        .any(|p| p.source == u32::MAX && p.target == 1500 && p.operand > 0.)
                );
            };
            last(&hit);
            cast(r, rx, &samples()[&88291]);
            assert!(r.world.alpha_detonation_deadline(1).is_some());
            let charging = basic(r, rx);
            assert!(
                !charging
                    .iter()
                    .filter_map(impact)
                    .any(|p| p.source == 1500 && p.target == 1500)
            );
            last(&charging);
        },
    );
}

#[tokio::test]
async fn reboot_cancels_the_original_pair_but_ordinary_death_only_reverses_speed() {
    let f = trace();
    aral(EntityTemplate::Alpha, |r, rx| {
        setup(r, true);
        let first = grant_ids(&charge(r, rx));
        for _ in 0..3 {
            advance(r, rx, TICK_HZ / 2);
            charge(r, rx);
        }
        let sent = lethal_hit(r, rx);
        let start = sent.iter().position(|m| m.is(Opcode::ActorUndead)).unwrap();
        assert_eq!(
            grant(&sent[start + 1]).unwrap().prefix.definition,
            grant(&f[&88966]).unwrap().prefix.definition
        );
        let mut reversal = speed(&f[&88968]).unwrap();
        reversal.actor = 1500;
        assert_eq!(speed(&sent[start + 3]), Some(reversal));
        for (idx, instance) in first.into_iter().enumerate() {
            let change = sent[start + 2 + 2 * idx].buff_mutation().unwrap();
            assert_eq!(
                (change.target, change.instance, change.change),
                (1500, instance, BuffChange::Cancel)
            );
        }
        assert_eq!(sent.iter().filter_map(speed).count(), 1);
        assert!(
            r.world
                .active_attack_speed_grant(1, SimBuffKind::AlphaCoreOverload)
                .is_none()
        );
        assert!(
            snapshot(r)
                .iter()
                .all(|m| overload(m).is_none() && speed(m).is_none())
        );
        advance(r, rx, 4 * TICK_HZ);
        assert!(matches!(
            r.world.alpha_reboot_timer(1),
            Some(halcyon_sim::AlphaRebootTimer::Recharging { .. })
        ));
        let second = grant_ids(&charge(r, rx));
        assert!(second.iter().all(|id| !first.contains(id)));
        let death = lethal_hit(r, rx);
        let idx = death
            .iter()
            .position(|m| m.opcode == f[&13197].opcode)
            .unwrap();
        reversal = speed(&f[&13198]).unwrap();
        reversal.actor = 1500;
        assert_eq!(speed(&death[idx + 1]), Some(reversal));
        assert_eq!(death.iter().filter_map(speed).count(), 1);
        assert!(
            !death
                .iter()
                .filter_map(|m| m.buff_mutation())
                .any(|b| second.contains(&b.instance))
        );
    });
}

//! ARAL 00, remote Alpha 1501. The control connection uses actor 1500.
use super::*;
use halcyon_protocol::{
    ActorResource, AttributeChange, BuffDefinition, BuffPrefix, ImpactBody, PlayTargetAbilityBody,
};
use halcyon_sim::BasicItem;

mod charge;
mod directive;
mod overload;

fn samples() -> BTreeMap<usize, Message> {
    fixtures::indexed(include_str!(
        "../../../modes/aral/fixtures/alpha_termination.tsv"
    ))
    .map(|(game, n, msg)| {
        assert_eq!(game, 0);
        (n, msg)
    })
    .collect()
}

#[test]
fn alpha_core_charge_and_enemy_vamp_independently_confirm_one_live_hp() {
    let packets = samples();
    let read = |n| ResourceChange::read(&packets[&n]).unwrap();
    let hit = |n| ImpactBody::read_body(&packets[&n].body).unwrap();
    let opening = read(88295);
    let shield = read(88296);
    assert_eq!(
        (
            opening.actor,
            opening.resource(),
            opening.set_mode,
            opening.value
        ),
        (1501, ActorResource::Hp, 1, 1.)
    );
    assert_eq!(
        (
            shield.actor,
            shield.resource(),
            shield.set_mode,
            shield.value
        ),
        (1501, ActorResource::Barrier, 0, 1000.)
    );
    let mut barrier = shield.value;
    let mut hp = opening.value;
    let first = grant(&packets[&82296]).unwrap().prefix;
    let stacks = [82296, 82607, 83947, 86465].map(|n| {
        let p = grant(&packets[&n]).unwrap().prefix;
        assert_eq!(
            (p.source, p.target, p.definition),
            (
                opening.actor,
                opening.actor,
                BuffDefinition::AlphaCoreOverloadStacksDebuff.as_raw()
            )
        );
        p.instance
    });
    assert!(stacks.windows(2).all(|p| p[0] < p[1]));
    for n in [88174, 88533] {
        let refresh = packets[&n].buff_mutation().unwrap();
        assert_eq!(
            (refresh.target, refresh.instance),
            (opening.actor, first.instance)
        );
    }
    for (&n, msg) in packets.range(88336..=88852) {
        if n == 88726 {
            let debit = read(n);
            assert_eq!(
                (debit.actor, debit.resource(), debit.set_mode),
                (opening.actor, ActorResource::Hp, 0)
            );
            let rate = 0.02 + 0.02 * stacks.len() as f32;
            assert_eq!(hp, 1. + hit(88534).operand);
            assert_eq!(debit.value.to_bits(), (-hp * rate).to_bits());
            hp += debit.value;
        }
        if !msg.is(Opcode::HealthImpact) {
            continue;
        }
        let p = hit(n);
        if p.target != opening.actor {
            continue;
        }
        if matches!(n, 88336 | 88390 | 88393) {
            let extra = if n == 88336 { 6. * 0.25 } else { 0. };
            assert_eq!(hit(n + 2).operand.to_bits(), (hp * 0.15 + extra).to_bits());
        }
        let absorbed = (-p.operand).max(0.).min(barrier);
        barrier -= absorbed;
        hp += p.operand + absorbed;
        assert_eq!(barrier > 0., n != 88852);
    }
    assert!(hp + hit(88877).operand > 0.);
    assert!(hp + hit(88877).operand + hit(88944).operand < 0.);
}

fn cast(r: &mut Room, rx: &mut mpsc::Receiver<Delivery>, play: &Message) -> Vec<Message> {
    let original = PlayTargetAbilityBody::read_body(&play.body).unwrap();
    r.world.entities.set_ability_ranks(0, [1, 1, 2]);
    let request = RequestTargetAbilityBody {
        target: original.target,
        selector: original.selector,
    }
    .encode_padded();
    r.receive(0, 0, request).unwrap();
    let mut sent = vec![];
    for _ in 0..5 {
        sent.extend(advance(r, rx, 1));
        if r.world.alpha_detonation_deadline(1).is_some() {
            break;
        }
    }
    sent
}

fn resumed(r: &Room) -> Vec<BuffPrefix> {
    let snapshot = r
        .ability_wire
        .reconnect_frames(&r.world, &r.scene_views[0], 0);
    assert!(
        !snapshot
            .iter()
            .filter_map(ResourceChange::read)
            .any(|c| c.actor == 1500
                && matches!(c.resource(), ActorResource::Hp | ActorResource::Barrier))
    );
    let mut markers = snapshot
        .iter()
        .filter_map(grant)
        .filter(|b| {
            b.prefix.target == 1500
                && matches!(
                    BuffDefinition::from_raw(b.prefix.definition),
                    Some(
                        BuffDefinition::AlphaSelfDestruct
                            | BuffDefinition::AlphaSelfDestructSelfSpeedBoost
                            | BuffDefinition::AlphaSelfDestructSelfSlow
                    )
                )
        })
        .map(|b| b.prefix)
        .collect::<Vec<_>>();
    markers.sort_by_key(|p| p.definition);
    let regen: Vec<_> = snapshot
        .iter()
        .filter_map(AttributeChange::read)
        .filter(|a| a.actor == 1500 && a.index == 1)
        .map(|a| a.value)
        .collect();
    if markers
        .iter()
        .any(|p| p.definition == BuffDefinition::AlphaSelfDestruct.as_raw())
    {
        assert_eq!(regen, [-1.]);
    } else {
        assert!(regen.is_empty());
    }
    markers
}

fn equip_serpent_mask(r: &mut Room) {
    equip(r, BasicItem::SerpentMask);
}

fn equip(r: &mut Room, item: BasicItem) {
    let pos = r.world.entities.position(0);
    let home = r.world.entities.position(2);
    r.world.entities.set_position(0, home);
    r.world.entities.set_gold(0, 10_000);
    r.world.purchase(1, item).unwrap();
    r.world.entities.set_position(0, pos);
}

#[tokio::test]
async fn alpha_blast_and_serpent_mask_reproduce_the_recorded_level_eleven_varya_contact() {
    use halcyon_protocol::{GrantAbilityBody, ItemGrantBody, LevelUpBody};
    let packets = samples();
    let mut level = 4;
    let mut rank = 0;
    for msg in packets.values() {
        if msg.is(Opcode::LevelUp) {
            let up = LevelUpBody::read_exact_or_padded(&msg.body).unwrap();
            assert_eq!(up.actor, 1504);
            level += up.operand as u8;
        } else if msg.is(Opcode::GrantAbility) {
            let point = GrantAbilityBody::read_exact_or_padded(&msg.body).unwrap();
            assert_eq!((point.actor, point.operand), (1501, 2));
            rank += 1;
        }
    }
    let mask = ItemGrantBody::read_exact_or_padded(&packets[&69706].body).unwrap();
    assert_eq!(
        (mask.actor, mask.item),
        (1501, BasicItem::SerpentMask.template())
    );
    assert_eq!((level, rank), (11, 2));
    aral_with_opponent(
        EntityTemplate::Alpha,
        Some(EntityTemplate::Varya),
        |r, rx| {
            r.world.entities.set_xp(1, 0.);
            for current in 4..level {
                assert_eq!(r.world.entities.level(1), current);
                let needed = r.world.native_xp_required(current).unwrap();
                r.world.award_mode_pace(0, needed);
            }
            assert_eq!(r.world.entities.level(1), level);
            equip_serpent_mask(r);
            cast(r, rx, &packets[&88291]);
            assert_eq!(r.world.entities.ability_ranks(0)[2], rank);
            advance(r, rx, 3 * TICK_HZ + TICK_HZ / 2 - 1);
            let blast = advance(r, rx, 1);
            let impacts = blast
                .iter()
                .filter(|m| m.is(Opcode::HealthImpact))
                .filter_map(|m| ImpactBody::read_body(&m.body).ok())
                .filter(|p| {
                    (p.source, p.target) == (1500, 1501) || (p.source, p.target) == (u32::MAX, 1500)
                })
                .collect::<Vec<_>>();
            let mut damage = ImpactBody::read_body(&packets[&88997].body).unwrap();
            let mut heal = ImpactBody::read_body(&packets[&88998].body).unwrap();
            (damage.source, damage.target, heal.target) = (1500, 1501, 1500);
            assert_eq!(impacts, [damage, heal]);
        },
    );
}

#[tokio::test]
async fn alpha_shield_break_precedes_the_explosion_and_keeps_the_reboot_alive() {
    use halcyon_protocol::{BuffChange, CancelAbilityBody};
    let packets = samples();
    aral_with_opponent(
        EntityTemplate::Alpha,
        Some(EntityTemplate::Celeste),
        |r, rx| {
            equip_serpent_mask(r);
            let sent = cast(r, rx, &packets[&88291]);
            let active = sent
                .iter()
                .filter_map(grant)
                .map(|b| b.prefix)
                .find(|b| b.definition == BuffDefinition::AlphaSelfDestruct.as_raw())
                .unwrap();
            // A deterministic enemy hit breaks the barrier and crosses the
            // remaining HP on the same tick, before the delayed explosion.
            advance(r, rx, TICK_HZ * 3 / 2);
            r.world.entities[1].item_stats.crystal = 8000.;
            r.world.entities.set_ability_ranks(1, [5, 1, 1]);
            r.world.entities.set_energy(1, 500.);
            r.world
                .command(
                    2,
                    Command::Cast {
                        slot: AbilitySlot::A,
                        target: CastTarget::Point(r.world.entities.position(0)),
                    },
                )
                .unwrap();
            let mut broken = Vec::new();
            for _ in 0..TICK_HZ {
                broken = advance(r, rx, 1);
                if r.world.alpha_detonation_deadline(1).is_none() {
                    break;
                }
            }
            let hit = broken
                .iter()
                .position(|m| {
                    m.is(Opcode::HealthImpact)
                        && ImpactBody::read_body(&m.body).is_ok_and(|p| {
                            p.source == 1501 && p.target == 1500 && p.operand < -1000.
                        })
                })
                .unwrap_or_else(|| panic!("no shield-breaking hit {broken:?}"));
            let shortened = broken
                .iter()
                .position(|m| {
                    m.buff_mutation().is_some_and(|b| {
                        b.target == 1500
                            && b.instance == active.instance
                            && b.change == BuffChange::Duration(0.)
                    })
                })
                .unwrap_or_else(|| panic!("missing 686 depletion {broken:?}"));
            assert!(hit < shortened);
            let play = PlayTargetAbilityBody::read_body(&packets[&88857].body).unwrap();
            assert_eq!(
                broken[shortened + 1],
                Message::ability_target_used(1500, play.target, play.selector)
            );
            let sight = grant(&broken[shortened + 2]).unwrap().prefix;
            assert_eq!(
                sight.definition,
                grant(&packets[&88858]).unwrap().prefix.definition
            );
            for index in 0..3 {
                let mut expected =
                    CancelAbilityBody::read_exact_or_padded(&packets[&(88859 + index)].body)
                        .unwrap();
                expected.actor = 1500;
                assert_eq!(broken[shortened + 3 + index], expected.encode_padded());
            }
            let mut restored = AttributeChange::read(&packets[&88862]).unwrap();
            restored.actor = 1500;
            assert_eq!(broken[shortened + 6], restored.message());
            assert!(resumed(r).is_empty());
            let Some(halcyon_sim::AlphaRebootTimer::Rebooting { instance, .. }) =
                r.world.alpha_reboot_timer(1)
            else {
                panic!("missing initial reboot {broken:?}");
            };
            let mut end = ResourceChange::read(&packets[&89005]).unwrap();
            end.actor = 1500;
            let delay = advance(r, rx, TICK_HZ / 2 - 1);
            assert!(
                !delay
                    .iter()
                    .filter_map(ResourceChange::read)
                    .any(|v| v == end)
            );
            let reboot_hp = r.world.entities.hp(0);
            let blast = advance(r, rx, 1);
            let damage = blast
                .iter()
                .position(|msg| {
                    msg.is(Opcode::HealthImpact)
                        && ImpactBody::read_body(&msg.body)
                            .is_ok_and(|p| p.source == 1500 && p.target == 1501 && p.operand < 0.)
                })
                .unwrap_or_else(|| panic!("missing blast {blast:?}"));
            let dealt = -ImpactBody::read_body(&blast[damage].body).unwrap().operand;
            let mut vamp = ImpactBody::read_body(&packets[&88998].body).unwrap();
            vamp.target = 1500;
            vamp.operand = dealt * 0.15;
            assert!(blast[damage + 1].is(Opcode::HealthImpact));
            assert_eq!(
                ImpactBody::read_body(&blast[damage + 1].body).unwrap(),
                vamp
            );
            let debit = blast
                .iter()
                .position(|m| ResourceChange::read(m) == Some(end))
                .unwrap();
            assert!(damage + 1 < debit);
            assert_eq!(r.world.entities.hp(0), reboot_hp);
            assert_eq!(
                blast
                    .iter()
                    .filter_map(ResourceChange::read)
                    .filter(|v| *v == end)
                    .count(),
                1
            );
            assert!(matches!(r.world.alpha_reboot_timer(1),
            Some(halcyon_sim::AlphaRebootTimer::Rebooting { instance: active, .. }) if active == instance));
        },
    );
}

#[tokio::test]
async fn alpha_termination_sets_hp_before_the_additive_barrier_on_the_control_connection() {
    let packets = samples();
    let original = PlayTargetAbilityBody::read_body(&packets[&88291].body).unwrap();
    aral(EntityTemplate::Alpha, |r, rx| {
        let sent = cast(r, rx, &packets[&88291])
            .into_iter()
            .filter(|m| {
                m.is(Opcode::PlayTargetAbility)
                    || grant(m).is_some_and(|b| b.prefix.target == 1500)
                    || AttributeChange::read(m).is_some_and(|c| c.actor == 1500 && c.index == 1)
                    || ResourceChange::read(m).is_some_and(|c| {
                        c.actor == 1500
                            && matches!(c.resource(), ActorResource::Hp | ActorResource::Barrier)
                    })
            })
            .collect::<Vec<_>>();
        assert_eq!(r.world.entities.hp(0), 1., "{sent:?}");
        let play = sent
            .iter()
            .position(|m| m.is(Opcode::PlayTargetAbility))
            .unwrap_or_else(|| panic!("missing 0415 {sent:?}"));
        let actions = sent
            .get(play..play + 7)
            .unwrap_or_else(|| panic!("incomplete Alpha activation {sent:?}"));
        for (idx, msg) in actions.iter().enumerate() {
            let mut actual = msg.clone();
            actual.pad_transport_body();
            let mut expected = packets[&(88291 + idx)].clone();
            if let Some(mut entry) = grant(&expected) {
                let current = grant(&actual).unwrap().prefix;
                entry.prefix.target = 1500;
                entry.prefix.source = 1500;
                entry.prefix.instance = current.instance;
                expected = entry.to_message().unwrap();
            } else if let Some(mut resource) = ResourceChange::read(&expected) {
                resource.actor = 1500;
                expected = resource.message();
            } else if let Some(mut stat) = AttributeChange::read(&expected) {
                stat.actor = 1500;
                expected = stat.message();
            } else {
                expected = Message::ability_target_used(1500, original.target, original.selector);
            }
            expected.pad_transport_body();
            assert_eq!(actual, expected, "#{idx} {sent:?}");
        }
        assert_eq!(
            sent.iter()
                .filter_map(ResourceChange::read)
                .filter(|c| c.resource() == ActorResource::Barrier)
                .count(),
            1
        );
        let barrier = grant(&actions[2]).unwrap().prefix;
        let speed = grant(&actions[3]).unwrap().prefix;
        advance(r, rx, 10);
        let mut phase = resumed(r);
        assert_eq!(phase.len(), 2);
        assert_eq!(
            (phase[0].instance, phase[0].duration()),
            (barrier.instance, 2.5)
        );
        assert_eq!(
            (phase[1].instance, phase[1].duration()),
            (speed.instance, 1.)
        );
        let middle = advance(r, rx, 20);
        let slow = grant(&packets[&88583]).unwrap().prefix;
        let grants = middle
            .iter()
            .filter_map(grant)
            .map(|b| b.prefix)
            .filter(|b| b.target == 1500 && b.definition == slow.definition)
            .collect::<Vec<_>>();
        assert_eq!(grants.len(), 1, "{middle:?}");
        assert_eq!(
            (grants[0].source, grants[0].duration_bits),
            (1500, slow.duration_bits)
        );
        advance(r, rx, 10);
        phase = resumed(r);
        assert_eq!(phase.len(), 2);
        assert_eq!(
            (phase[0].instance, phase[0].duration()),
            (barrier.instance, 1.)
        );
        assert_eq!(
            (phase[1].instance, phase[1].duration()),
            (grants[0].instance, 1.)
        );
        let end = advance(r, rx, 20);
        let mut restored = AttributeChange::read(&packets[&88862]).unwrap();
        restored.actor = 1500;
        assert_eq!(
            end.iter()
                .filter_map(AttributeChange::read)
                .filter(|a| *a == restored)
                .count(),
            1,
            "{end:?}"
        );
        assert!(resumed(r).is_empty());
        assert!(r.world.alpha_reboot_timer(1).is_none());
        advance(r, rx, 9);
        assert!(r.world.alpha_reboot_timer(1).is_none());
        let blast = advance(r, rx, 1);
        let mut expired = ResourceChange::read(&packets[&89005]).unwrap();
        expired.actor = 1500;
        let impact = blast
            .iter()
            .position(|m| {
                m.is(Opcode::HealthImpact)
                    && ImpactBody::read_body(&m.body)
                        .is_ok_and(|p| p.source == 1500 && p.target == 1501 && p.operand < 0.)
            })
            .unwrap_or_else(|| panic!("missing explosion {blast:?}"));
        let finish = blast
            .iter()
            .position(|m| ResourceChange::read(m) == Some(expired))
            .unwrap_or_else(|| panic!("missing primary pool write {blast:?}"));
        assert!(impact < finish);
        assert!(r.world.entities.hp(0) > 0.);
        assert!(matches!(
            r.world.alpha_reboot_timer(1),
            Some(halcyon_sim::AlphaRebootTimer::Rebooting { .. })
        ));
    });
}

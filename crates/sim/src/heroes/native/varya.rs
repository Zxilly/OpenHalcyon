//! Chain Lightning and the two spells that borrow its visual effects.
use crate::ecs::progression::{Contact, ImpactSpan};
use crate::heroes::engine::HeroKitContext;
use crate::{
    AbilitySlot, ArcRecursionPhase, DamageSchool, HeroAbilityEvent, ImpactEffect, Kind, Position,
    TICK_HZ,
};

pub(crate) fn chain_targets(
    ctx: &HeroKitContext<'_, '_>,
    center: Position,
    primary: Option<usize>,
) -> Vec<usize> {
    let rank = ctx.room.entities.ability_ranks(ctx.caster)[2];
    let bonus = if rank == 0 {
        0
    } else {
        ctx.vars("Ability__Varya__C", rank)
            .var3("PASSIVE_CHAIN_BONUS", [1., 2., 3.]) as usize
    };
    let level = f32::from(ctx.room.entities.level(ctx.caster).max(1));
    let radius = 3.75 + 0.15 * (level - 1.0);
    let mut victims = targets(ctx, center, primary, radius);
    victims.truncate(3 + bonus);
    victims
}

/// ARAL 00 #66636..71. Each hop has its own contact, then the
/// primary closes. Neither lethal hop pays a bounty during the chain.
pub(crate) fn spear(
    ctx: &mut HeroKitContext<'_, '_>,
    pending: &mut crate::ecs::progression::PendingDefeats,
    primary: usize,
    damage: f32,
    hop_damage: f32,
    stun_seconds: f32,
) {
    let target = ctx.room.entities[primary].id;
    ctx.events.push(
        HeroAbilityEvent::VaryaSpearHit {
            source: ctx.caster_id(),
            target,
            projectile: ctx.room.impact_projectile,
        }
        .into(),
    );
    if ctx.room.entities[primary].kind != Kind::Hero {
        spear_contact(ctx, primary, damage, ImpactEffect::VaryaSpear, stun_seconds);
        return;
    }
    let victims = chain_targets(ctx, ctx.room.entities.position(primary), Some(primary));
    let mut previous = target;
    ctx.committed_group(
        pending,
        &victims,
        crate::ecs::progression::Components::Single(DamageSchool::Crystal),
        |room, i| ImpactEffect::VaryaSpearHop {
            previous: std::mem::replace(&mut previous, room.entities[i].id),
        },
        |ctx, i, effect| {
            // #20914 (00): (130 + 1.3 * 60) * 1.2 / 2 = 124.8.
            // #45222 (07): (200 + 1.3 * 130) * 1.01 / 2 = 186.345.
            let raw = if ctx.room.is_aral_lane() && ctx.room.entities[i].kind == Kind::Minion {
                hop_damage * 0.5
            } else {
                hop_damage
            };
            spear_contact(ctx, i, raw, effect, 0.);
        },
        |ctx| spear_contact(ctx, primary, damage, ImpactEffect::VaryaSpear, stun_seconds),
    );
}

/// The spear emits the main flash, resolves each hop, and finally
/// contacts the original victim. A blocked contact still reveals its
/// victim. ARAL 00 #74548..70 has four hops and no primary health packet.
fn spear_contact(
    ctx: &mut HeroKitContext<'_, '_>,
    index: usize,
    damage: f32,
    effect: ImpactEffect,
    stun_seconds: f32,
) {
    if index >= ctx.room.entities.len()
        || damage <= 0.
        || !damage.is_finite()
        || ctx.room.entities.hp(index) <= 0.
        || ctx.room.is_untargetable(index)
    {
        return;
    }
    let aral = ctx.room.is_aral_lane();
    let source = ctx.caster_id();
    let target = ctx.room.entities[index].id;
    let kind = ctx.room.entities[index].kind;
    let primary = effect == ImpactEffect::VaryaSpear;
    if aral && let ImpactEffect::VaryaSpearHop { previous } = effect {
        ctx.events.push(
            HeroAbilityEvent::VaryaSpearBeam {
                source,
                target,
                previous,
            }
            .into(),
        );
    }
    if aral
        && primary
        && stun_seconds > 0.
        && matches!(
            kind,
            Kind::Hero | Kind::Tower | Kind::Crystal | Kind::Armory
        )
    {
        ctx.deal_controlled_damage(
            index,
            damage,
            DamageSchool::Crystal,
            effect,
            crate::ecs::progression::OnContact::Stun {
                seconds: stun_seconds,
            },
        );
    } else {
        ctx.deal_damage_with_effect(index, damage, DamageSchool::Crystal, 0., false, effect);
    }
    if !aral {
        ctx.apply_reveal(index, 1.);
        if primary && kind == Kind::Hero {
            ctx.apply_stun(index, stun_seconds);
        }
    }
}

/// ARAL 00 #66637..44 and #87677..86. The true sight closes each
/// individual hop after equipment and vampirism, before a lethal reward.
pub(crate) fn finish_spear(
    room: &mut crate::Room<'_>,
    _: usize,
    contact: &Contact,
    _: &mut ImpactSpan<'_>,
) {
    if !room.is_aral_lane()
        || !matches!(
            contact.effect,
            ImpactEffect::VaryaSpear | ImpactEffect::VaryaSpearHop { .. }
        )
    {
        return;
    }
    room.apply_true_sight_reveal(contact.target_idx, room.tick + TICK_HZ);
}

// #27022..27046, #7038..7053 (07): each hero contact restores
// two shares of energy and applies two independent 975s.
pub(crate) fn arc_contacts(
    ctx: &mut HeroKitContext<'_, '_>,
    center: Position,
    rank: u8,
    phase: ArcRecursionPhase,
) {
    let v = ctx.vars("Ability__Varya__B", rank);
    let radius = v.var("TARGET_SEARCH_RADIUS", [7.3, 7.3, 7.3, 7.3, 8.3]);
    let damage =
        v.dmg_cp(0, [40., 70., 100., 130., 190.], 0.6) * ctx.talent_dmg_mult(AbilitySlot::B);
    let barrier = v.var("BARRIER_PER_STRIKE", [0.03; 5])
        * ctx.talent_barrier_mult(AbilitySlot::B)
        * ctx.room.entities.max_hp(ctx.caster);
    let energy = v.var("ENERGY_PER_STRIKE", [0.05; 5]) * ctx.room.entities.max_energy(ctx.caster);
    let duration = v.var("BARRIER_DURATION", [2.; 5]);
    let limit = v.var("TARGETS_TO_DAMAGE", [3.; 5]) as usize;
    let source = ctx.caster_id();
    let candidates = targets(ctx, center, None, radius);
    for target in candidates.into_iter().take(limit) {
        let kind = ctx.room.entities[target].kind;
        let raw = if kind == Kind::Minion {
            damage * 0.5
        } else {
            damage
        };
        let charges = if kind == Kind::Hero { 2 } else { 1 };
        ctx.deal_damage_with_effect(
            target,
            raw,
            DamageSchool::Crystal,
            0.,
            false,
            ImpactEffect::VaryaArc,
        );
        let mut vitals = ctx.room.entities.vitals(ctx.caster);
        let before = vitals.energy;
        vitals.energy = (before + energy * f32::from(charges)).min(vitals.max_energy);
        ctx.room.entities.set_vitals_accounted(
            ctx.caster,
            vitals,
            crate::ecs::actors::SilentVitalsReason::ExplicitEventEmitted,
        );
        // The first 975 grants an extra share. #36424..36427 are three
        // grants for two 975s, then #36820..36821 net exactly -3 shares.
        // A second dash refreshes the pool without another opening grant.
        let mut layers = charges;
        if ctx.room.is_aral_lane() {
            use crate::heroes::engine::marks::VARYA_ARC_BARRIER;
            layers += u8::from(ctx.mark_stacks(ctx.caster, VARYA_ARC_BARRIER) == 0);
            ctx.add_mark(ctx.caster, VARYA_ARC_BARRIER, 1, 1, duration);
        }
        let status = ctx.room.entities.status_mut(ctx.caster);
        if ctx.tick >= status.barrier_until {
            status.barrier = 0.;
        }
        status.barrier += barrier * f32::from(layers);
        status.barrier_until = status
            .barrier_until
            .max(ctx.tick + super::super::engine::seconds_to_ticks(duration));
        ctx.room.entities.sync_shield_state(ctx.caster, ctx.tick);
        ctx.events.push(
            HeroAbilityEvent::VaryaArcHit {
                source,
                target: ctx.room.entities[target].id,
                energy: vitals.energy - before,
                barrier,
                charges,
            }
            .into(),
        );
    }
    if phase != ArcRecursionPhase::Charged {
        ctx.reset_attack_cd();
        ctx.add_decaying_speed_mark(
            ctx.caster,
            crate::heroes::engine::marks::VARYA_DECAYING_SPEED,
            1.1,
            2.2,
        );
        ctx.events.push(
            HeroAbilityEvent::VaryaSpeed {
                source,
                chain_target: None,
                cooldown_seconds: 0.,
            }
            .into(),
        );
    }
}

pub(crate) fn attack_speed(ctx: &HeroKitContext<'_, '_>) -> f32 {
    let base = ctx.room.entities[ctx.caster]
        .base_attack_speed(ctx.room.entities.level(ctx.caster))
        .unwrap_or(1.);
    if ctx.room.is_aral_lane() {
        base + ctx.eval_inputs().bonus_as
    } else {
        base
    }
}

// ARAL 00 #7804/7855/7874 and #68196. The refresh and contact fall
// on the 10 Hz combat clock. Attack speed shortens both intervals.
pub(crate) fn beam_schedule(ctx: &HeroKitContext<'_, '_>) -> (u64, u64) {
    let speed = if ctx.room.is_aral_lane() {
        attack_speed(ctx)
    } else {
        1.
    };
    let steps = |n: f32| (n / speed).round().max(1.) as u64 * (TICK_HZ / 10);
    let refresh = steps(3.);
    let contact = if ctx.room.is_5v5_enabled() || ctx.room.is_aral_lane() {
        steps(5.).max(refresh + TICK_HZ / 10)
    } else {
        refresh
    };
    (refresh, contact)
}

// Minions without shield expose the unmitigated pair. At level 4 with
// 60 CP the ordinary attack is 97, the primary and every hop are 91.
// At level 5: 101, 99, 99 (#19768). ARAL 07 #11299 gives 97.25/91.5.
pub(crate) fn chain_damage(ctx: &HeroKitContext<'_, '_>) -> (f32, f32) {
    let cp = ctx.eval_inputs().cp;
    // Rise c65272bb, two Crystal Bits. Before the Very Easy multiplier,
    // both contacts are 52 at level one (#12845..52) and 60 at level
    // two (#25593..99, #27662). Baron takes the same mitigated primary
    // and secondary (#23297, #22203).
    if ctx.room.is_aral_lane() || ctx.room.is_5v5_enabled() {
        let level = ctx.room.entities.level(ctx.caster).saturating_sub(1);
        let damage = 37. + 8. * f32::from(level) + cp * 0.5;
        (damage, damage)
    } else {
        (20. + cp * 0.35, 20. + cp * 0.25)
    }
}

pub(crate) fn targets(
    ctx: &HeroKitContext<'_, '_>,
    pos: Position,
    primary: Option<usize>,
    radius: f32,
) -> Vec<usize> {
    let mut targets = ctx.enemies_in_radius(pos, radius, false);
    // ARAL 00 #9695 follows a hero with tower 2007.
    if ctx.room.is_aral_lane() {
        targets.extend(ctx.room.entities.iter().enumerate().filter_map(|(i, e)| {
            (matches!(e.kind, Kind::Tower | Kind::Armory | Kind::Crystal)
                && e.team != ctx.caster_team()
                && ctx.room.entities.hp(i) > 0.
                && pos.dist(ctx.room.entities.position(i)) <= radius)
                .then_some(i)
        }));
    }
    targets.retain(|&target| Some(target) != primary && !ctx.room.is_untargetable(target));
    targets.sort_by(|&a, &b| {
        ctx.room
            .entities
            .position(a)
            .dist(pos)
            .total_cmp(&ctx.room.entities.position(b).dist(pos))
            .then_with(|| ctx.room.entities[a].id.cmp(&ctx.room.entities[b].id))
    });
    targets
}

// All 36 ARAL chains with additional targets spend 170 once after the
// last 964. None of the other 78 primary strikes has a debit.
pub(crate) fn pay_chain(ctx: &mut HeroKitContext<'_, '_>, amount: f32) {
    let source = ctx.caster_id();
    let energy = ctx.room.entities.energy(ctx.caster);
    ctx.room.entities.set_energy_accounted(
        ctx.caster,
        (energy - amount).max(0.),
        crate::ecs::actors::SilentVitalsReason::ExplicitEventEmitted,
    );
    ctx.events
        .push(HeroAbilityEvent::VaryaChainSpent { source, amount }.into());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CastTarget, CombatEvent, Event, World, ecs::world::Stats};
    use halcyon_data::{EntityTemplate, GameData};
    use std::num::NonZeroU8;

    fn aral(cp: f32) -> World {
        let data = GameData::builtin();
        let mut world = World::from_data(77, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.select_hero(0, "Varya", data).unwrap();
        world.use_aral_lane().unwrap();
        world.entities.set_position(0, Position { x: 0., y: 4. });
        world.entities[0].item_stats.crystal = cp;
        world
    }

    fn minion(world: &mut World, x: f32) -> usize {
        world.spawn_lane_minion(
            1,
            Stats::new(EntityTemplate::RangedMinion, 1000., 0., 0., 0., 0.),
            Position { x, y: 5. },
            &mut Vec::new(),
        );
        world.entities.len() - 1
    }

    #[test]
    fn varya_spear_ends_each_lethal_hop_after_vamp_and_before_its_defeat() {
        // ARAL 00 #66637..44, #66693 and #66704. End both hops even
        // though they hit targets that cannot survive the first component.
        let mut w = aral(0.);
        w.entities.set_gold(0, 16_000);
        let shop_position = w.entities.position(2);
        w.entities.set_position(0, shop_position);
        w.purchase(1, crate::BasicItem::EveOfHarvest).unwrap();
        w.entities.set_hp(0, 100.);
        for x in [2., 4.] {
            let i = minion(&mut w, x);
            let target = w.entities[i].id;
            w.entities.set_hp(i, 37.5);
            let mut events = Vec::new();
            spear_contact(
                &mut HeroKitContext::new(&mut w, &mut events, 0),
                i,
                326.7,
                ImpactEffect::VaryaSpearHop { previous: 2 },
                0.,
            );
            let pos = |find: fn(&Event) -> bool| {
                events
                    .iter()
                    .position(find)
                    .unwrap_or_else(|| panic!("{events:?}"))
            };
            let damage = pos(|e| {
                matches!(
                    e,
                    Event::Combat(CombatEvent::Damage {
                        effect: ImpactEffect::VaryaSpearHop { .. },
                        ..
                    })
                )
            });
            let heal = pos(|e| matches!(e, Event::Combat(CombatEvent::Heal { target: 1, .. })));
            let reveal = pos(|e| matches!(e, Event::Combat(CombatEvent::ContactClosed { .. })));
            let death = pos(|e| matches!(e, Event::Lifecycle(crate::LifecycleEvent::Death { .. })));
            assert!(
                damage < heal && heal < reveal && reveal < death,
                "{events:?}"
            );
            assert!(
                matches!(&events[heal],Event::Combat(CombatEvent::Heal{amount,..}) if (*amount-5.625).abs()<0.001)
            );
            assert_eq!(
                events
                    .iter()
                    .filter(|e| matches!(e,
                Event::Combat(CombatEvent::ContactClosed{target:victim,..}) if *victim==target))
                    .count(),
                1
            );
        }
    }

    #[test]
    fn varya_spear_has_distinct_true_sight_and_mutual_sight_deadlines_even_on_absorption() {
        for blocked in [true, false] {
            let mut w = aral(0.);
            w.tick = 10;
            if blocked {
                let status = w.entities.status_mut(1);
                status.barrier = 1000.;
                status.barrier_until = 200;
                w.entities.sync_shield_state(1, 10);
            }
            let hp = w.entities.hp(1);
            let mut events = Vec::new();
            spear_contact(
                &mut HeroKitContext::new(&mut w, &mut events, 0),
                1,
                100.,
                ImpactEffect::VaryaSpear,
                0.,
            );
            assert_eq!(w.entities.hp(1) == hp, blocked);
            assert_eq!(w.entities.status(1).reveal_until, 30);
            assert_eq!(w.entities.status(0).attack_reveal_until, [0, 40]);
            assert_eq!(w.entities.status(1).attack_reveal_until, [40, 0]);
            assert_eq!(
                events
                    .iter()
                    .filter(|e| matches!(
                        e,
                        Event::Combat(CombatEvent::ContactClosed { target: 2, .. })
                    ))
                    .count(),
                1
            );
        }
    }

    #[test]
    fn rise_chain_uses_both_crystal_bits_and_gains_eight_per_level() {
        let data = GameData::builtin();
        let mut world = World::from_data(77, 10, data).unwrap();
        world.select_hero(0, "Varya", data).unwrap();
        world.use_sovereigns_rise_5v5(Some(data)).unwrap();
        for _ in 0..2 {
            world.purchase(1, crate::BasicItem::CrystalBit).unwrap();
        }
        for (level, raw) in [(1, 52_f32), (2, 60.)] {
            world.entities.set_level(0, level);
            let mut events = Vec::new();
            let ctx = HeroKitContext::new(&mut world, &mut events, 0);
            assert_eq!(ctx.eval_inputs().cp, 30.);
            assert_eq!(chain_damage(&ctx), (raw, raw));
        }
    }

    #[test]
    fn varya_chain_primary_and_hops_match_level_and_crystal_pairs() {
        for (level, cp, expected) in [(4, 60., 91.), (5, 60., 99.), (5, 45., 91.5)] {
            let mut world = aral(cp);
            world.entities.set_level(0, level);
            let mut events = Vec::new();
            let ctx = HeroKitContext::new(&mut world, &mut events, 0);
            assert_eq!(chain_damage(&ctx), (expected, expected));
        }
    }

    #[test]
    fn early_arc_accounts_for_one_opening_barrier_and_clipped_energy() {
        // 2becf48d #16615..23: two minion contacts, three barrier shares.
        let mut world = aral(45.);
        world.entities.set_max_hp(0, 1182.);
        world.entities.set_max_energy(0, 1150.);
        world.entities.set_energy(0, 1080.);
        let first = minion(&mut world, 4.);
        let second = minion(&mut world, 3.);
        let mut events = Vec::new();
        arc_contacts(
            &mut HeroKitContext::new(&mut world, &mut events, 0),
            Position { x: 4., y: 5. },
            2,
            ArcRecursionPhase::Early,
        );
        let hits = events
            .iter()
            .filter_map(|event| match *event {
                Event::HeroAbility(HeroAbilityEvent::VaryaArcHit {
                    source: 1,
                    target,
                    energy,
                    charges,
                    barrier,
                }) => Some((target, energy, charges, barrier)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            hits,
            [
                (world.entities[first].id, 57.5, 1, 35.46),
                (world.entities[second].id, 12.5, 1, 35.46),
            ]
        );
        assert_eq!(world.entities.energy(0), 1080. + hits[0].1 + hits[1].1);
        assert_eq!(
            world.entities.shield_state(0).barrier,
            2. * hits[0].3 + hits[1].3
        );
        world.verify_shield_states_synced().unwrap();
    }

    #[test]
    fn varya_arc_keeps_the_three_nearest_and_doubles_only_a_hero_reward() {
        let mut world = aral(60.);
        world.entities.set_position(1, Position { x: 2., y: 4. });
        world.entities.set_energy(0, 500.);
        world.entities.set_max_energy(0, 1300.);
        world.entities.set_max_hp(0, 1317.);
        let targets = [
            minion(&mut world, 4.),
            minion(&mut world, 3.),
            minion(&mut world, 5.),
        ];
        let mut events = Vec::new();
        arc_contacts(
            &mut HeroKitContext::new(&mut world, &mut events, 0),
            Position { x: 2., y: 4. },
            2,
            ArcRecursionPhase::Charged,
        );
        let hits = events
            .iter()
            .filter_map(|e| match *e {
                Event::HeroAbility(HeroAbilityEvent::VaryaArcHit {
                    target,
                    energy,
                    charges,
                    barrier,
                    ..
                }) => {
                    assert!((barrier - 39.51).abs() < 0.001);
                    Some((target, energy, charges))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            hits,
            [
                (2, 130., 2),
                (world.entities[targets[1]].id, 65., 1),
                (world.entities[targets[0]].id, 65., 1)
            ]
        );
        assert_eq!(world.entities.energy(0), 760.);
        for (i, target) in targets.into_iter().enumerate() {
            let lost = world.entities.max_hp(target) - world.entities.hp(target);
            assert!((lost - if i < 2 { 53. } else { 0. }).abs() < 0.001);
        }
    }

    #[test]
    fn varya_spear_talent_scales_each_minion_hop_once_before_halving() {
        for (talent, rank, cp, expected) in [(20, 3, 60., 124.8), (1, 5, 130., 186.345)] {
            let mut world = aral(cp);
            world
                .set_named_talent(
                    1,
                    Some(("Talent_Varya_TalentA", NonZeroU8::new(talent).unwrap())),
                    GameData::builtin(),
                )
                .unwrap();
            world.entities.set_position(1, Position { x: 4., y: 4. });
            let first = minion(&mut world, 4.);
            let second = minion(&mut world, 5.);
            let mut events = Vec::new();
            world
                .kit_execute_release(
                    0,
                    AbilitySlot::A,
                    rank,
                    CastTarget::Point(Position { x: 6., y: 4. }),
                    &mut events,
                )
                .unwrap();
            for _ in 0..6 {
                events.extend(world.step());
            }
            let hops = events
                .iter()
                .filter_map(|e| match *e {
                    Event::Combat(CombatEvent::Damage {
                        target,
                        effect: ImpactEffect::VaryaSpearHop { previous },
                        amount,
                        ..
                    }) => {
                        assert!(
                            (amount - expected).abs() < 0.005,
                            "{talent} {amount} vs {expected}"
                        );
                        Some((previous, target))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            let a = world.entities[first].id;
            let b = world.entities[second].id;
            assert_eq!(hops, [(2, a), (a, b)]);
        }
    }
}

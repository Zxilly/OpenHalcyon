//! Native casts, overlapping effects and non-hero declarations at delivery boundaries.
use super::continuity_edges::{snapshots, walk};
use super::*;
use crate::transport::micro_trace_tests::replay_observer;
use halcyon_protocol::ForcedMoveMode;

fn point(slot: AbilitySlot, x: f32) -> Command {
    Command::Cast {
        slot,
        target: CastTarget::Point(Position { x, y: 0. }),
    }
}

fn batch(c: &Client, tick: u64) -> &[Message] {
    &c.history.iter().find(|(t, _)| *t == tick).unwrap().1
}

fn cooldown(m: &Message, key: u32, value: f32) {
    assert!(m.is(Opcode::ModifyCooldown));
    assert_eq!(
        ModifyCooldownBody::read_exact_or_padded(&m.body).unwrap(),
        ModifyCooldownBody {
            owner: OWNER,
            key,
            value,
            mode: 1
        }
    );
}

fn charges(m: &Message, ability_slot: u32, operand: u32) {
    assert!(m.is(Opcode::ModifyAbilityCharges));
    assert_eq!(
        ModifyAbilityChargesBody::read_exact_or_padded(&m.body).unwrap(),
        ModifyAbilityChargesBody {
            owner: OWNER,
            ability_slot,
            operand,
            mode: 1
        }
    );
}

fn impacts(c: &Client, source: u32, target: u32) -> Vec<(u64, f32, u16, u8, u8)> {
    c.history
        .iter()
        .flat_map(|(t, b)| {
            b.iter()
                .filter_map(hit)
                .filter(move |h| h.source == source && h.target == target)
                .map(move |h| (*t, h.operand, h.word, h.byte, h.flag))
        })
        .collect()
}

fn core_charge() -> Duel {
    let mut d = Duel::new(CasualAral, "Alpha", 3.);
    d.order(Command::Cast {
        slot: AbilitySlot::B,
        target: CastTarget::Entity(d.victim),
    });
    d
}

#[tokio::test]
async fn core_charge_pays_before_thrusters_and_waits_two_ticks_for_contact() {
    let mut d = core_charge();
    let b = batch(&d.seat, 702);
    let i = b
        .iter()
        .position(|m| {
            application(m).is_some_and(|g| g.definition == Def::AlphaThrusterPfx.as_raw())
        })
        .unwrap();
    delta(&b[i - 1], ActorResource::Hp, -24.9076);
    assert_eq!(
        assert_grant(&b[i], Def::AlphaThrusterPfx, OWNER, OWNER, 0.1),
        30002
    );
    let dash = b[i + 1].forced_move().unwrap();
    assert_eq!(
        (dash.actor, dash.mode, dash.speed, dash.destination),
        (
            OWNER,
            ForcedMoveMode::Dash,
            16.,
            [f32::from_bits(0x3fb33746), f32::from_bits(0x3d192e1f), 0.]
        )
    );
    walk(&mut d, 2);
    assert_eq!(
        impacts(&d.seat, OWNER, ENEMY),
        [(704, -71.61379, 15, 0, 0), (704, -15.277555, 3, 1, 0)]
    );
}

#[tokio::test]
async fn charge_contact_arms_distinct_overload_clocks_before_the_refund() {
    let mut d = core_charge();
    walk(&mut d, 2);
    let b = batch(&d.seat, 704);
    let i = b
        .iter()
        .position(|m| hit(m).is_some_and(|h| h.word == 3))
        .unwrap();
    let defs = [
        Def::AlphaCoreOverloadStacksBuff,
        Def::AlphaCoreOverloadStacksDebuff,
    ];
    for (j, def) in defs.into_iter().enumerate() {
        assert_eq!(
            assert_grant(&b[i + 1 + j], def, OWNER, OWNER, 8.),
            30003 + j as u32
        );
    }
    for m in snapshots(&mut d).await {
        for def in defs {
            let g = active(&m, OWNER, def).unwrap();
            assert_eq!(
                (g.prefix.source, g.stacks, g.expires),
                (OWNER, 1, Some(864))
            );
        }
    }
    walk(&mut d, 4);
    let refund = batch(&d.seat, 708)
        .iter()
        .find(|m| m.is(Opcode::ModifyCooldown))
        .unwrap();
    cooldown(refund, 0xd60c580b, f32::from_bits(0x3ea30ead));
}

fn ribbon() -> Duel {
    let mut d = Duel::new(CasualAral, "Malene", 3.);
    d.order(point(AbilitySlot::A, 4.));
    d.order(Command::Attack(d.victim));
    walk(&mut d, 7);
    d
}

#[tokio::test]
async fn light_ribbon_launch_and_basic_have_separate_selectors_before_root() {
    let d = ribbon();
    let b = batch(&d.seat, 707);
    let i = b
        .iter()
        .position(|m| m.is(Opcode::PlayPointAbility))
        .unwrap();
    delta(&b[i - 1], ActorResource::Energy, -40.);
    let play = PlayPointAbilityBody::read_exact_or_padded(&b[i].body).unwrap();
    assert_eq!(
        (play.actor, play.selector, play.coordinates),
        (OWNER, 0, [4., f32::from_bits(0x3d192e1f), 0.])
    );
    let m = batch(&d.seat, 708)
        .iter()
        .find(|m| m.is(Opcode::PlayTargetAbility))
        .unwrap();
    let a = PlayTargetAbilityBody::read_exact_or_padded(&m.body).unwrap();
    assert_eq!((a.actor, a.target, a.selector), (OWNER, ENEMY, 15));
    let root = active(&d.seat.model, ENEMY, Def::Rooted).unwrap();
    assert_eq!(
        (root.prefix.source, root.prefix.instance, root.expires),
        (OWNER, 4194821, Some(730))
    );
}

#[tokio::test]
async fn ribbon_reconnect_after_root_keeps_the_basic_in_flight() {
    let mut d = ribbon();
    for m in snapshots(&mut d).await {
        let g = active(&m, ENEMY, Def::Rooted).unwrap();
        assert_eq!((g.prefix.source, g.expires), (OWNER, Some(730)));
    }
    walk(&mut d, 6);
    assert_eq!(
        impacts(&d.seat, OWNER, ENEMY),
        [(710, -45.832664, 10, 1, 0), (716, -67.221245, 5, 1, 0)]
    );
}

fn sigil() -> Duel {
    let mut d = Duel::with_setup(CasualAral, "Lyra", 10., |w| w.entities.set_hp(0, 100.)).0;
    d.order(point(AbilitySlot::A, 2.));
    walk(&mut d, 69);
    d
}

#[tokio::test]
async fn imperial_sigil_includes_the_fractional_heal_after_thirty_one_full_pulses() {
    let d = sigil();
    let mut expected: Vec<_> = (711..=771).step_by(2).map(|t| (t, 2.5, 5, 0, 0)).collect();
    expected.push((771, 0.000005321503, 5, 0, 0));
    assert_eq!(impacts(&d.seat, OWNER, OWNER), expected);
    let b = batch(&d.seat, 771);
    let i = b.iter().position(|m| m.is(Opcode::ModifyCooldown)).unwrap();
    cooldown(&b[i], 0x589c2e36, 14.);
    assert_eq!(hit(&b[i + 1]).unwrap().operand, 0.000005321503);
    assert_eq!(
        assert_grant(&b[i + 2], Def::LyraSpiritFlameSpeedBoost, OWNER, OWNER, 2.),
        4194661
    );
}

#[tokio::test]
async fn sigil_retirement_keeps_only_the_terminal_speed_clock() {
    let mut d = sigil();
    let b = batch(&d.seat, 709);
    let i = b.iter().position(|m| m.is(Opcode::EntitySpawn)).unwrap();
    assert_eq!(
        assert_grant(&b[i + 1], Def::Revealed, OWNER, 40000, -1.),
        30000
    );
    assert_eq!(
        assert_grant(&b[i + 2], Def::LyraSpiritFlame, OWNER, 40000, -1.),
        30001
    );
    assert_eq!(
        assert_grant(
            &b[i + 3],
            Def::LyraSpiritFlameDetonateAvailable,
            OWNER,
            OWNER,
            -1.
        ),
        30002
    );
    let retired: Vec<_> = batch(&d.seat, 771)
        .iter()
        .filter(|m| m.is(Opcode::DestroyEntity))
        .map(|m| DestroyEntityBody::read_body(&m.body).unwrap().actor)
        .collect();
    assert_eq!(retired, [40000]);
    for m in snapshots(&mut d).await {
        assert!(!m.actors.contains_key(&40000));
        assert!(active(&m, OWNER, Def::LyraSpiritFlameDetonateAvailable).is_none());
        let speed = active(&m, OWNER, Def::LyraSpiritFlameSpeedBoost).unwrap();
        assert_eq!((speed.prefix.source, speed.expires), (OWNER, Some(811)));
    }
}

#[tokio::test]
async fn fish_food_preserves_the_retreat_origin_on_both_sides_of_stun() {
    let (c, _) = replay_client("aral_fish_food_karas");
    let b = batch(&c, 328);
    let i = b
        .iter()
        .position(|m| application(m).is_some_and(|g| g.definition == Def::Stunned.as_raw()))
        .unwrap();
    assert_eq!(assert_grant(&b[i], Def::Stunned, OWNER, ENEMY, 0.5), 589);
    for m in [&b[i - 1], &b[i + 1]] {
        assert!(m.is(Opcode::MoveToCorrection));
        let p = PositionBody::read_body(&m.body).unwrap();
        assert_eq!(
            (p.actor, p.x.to_bits(), p.y.to_bits()),
            (ENEMY, 0x40079631, 0xbf1a6461)
        );
    }
    let expected: Vec<_> = (0..=10)
        .map(|r| (ENEMY, r, 0, 0))
        .chain([2000, 2001, 2004].map(|r| (ENEMY, r, 0, 1)))
        .collect();
    let cancels: Vec<_> = b[i + 2..]
        .iter()
        .take_while(|m| m.is(Opcode::CancelAbility))
        .map(|m| {
            let a = CancelAbilityBody::read_exact_or_padded(&m.body).unwrap();
            (a.actor, a.reference, a.cancel_shared, a.is_item)
        })
        .collect();
    assert_eq!(cancels, expected);
}

async fn reboot_recharge(q: KnownQueue, rank: u8, seconds: f32, instance: u32) {
    let mut d = Duel::new(q, "Alpha", 3.);
    let events = {
        let mut r = d.seat.room.lock().unwrap();
        r.world.entities.set_ability_ranks(0, [1, 1, rank]);
        r.world.apply_true_damage(d.source, 100000.)
    };
    publish(&mut d.seat, events);
    let entry = batch(&d.seat, 702);
    let undead = entry
        .iter()
        .position(|m| m.is(Opcode::ActorUndead))
        .unwrap();
    assert_eq!(
        assert_grant(&entry[undead + 1], Def::Rebooting, OWNER, OWNER, 3.5),
        instance
    );
    walk(&mut d, 69);
    let b = batch(&d.seat, 771);
    let keys: Vec<_> = b.iter().filter(|m| m.is(Opcode::ModifyCooldown)).collect();
    assert_eq!(keys.len(), 3);
    cooldown(keys[0], 0xb5dc2aea, 0.);
    cooldown(keys[1], 0xb4dc2957, 0.);
    cooldown(keys[2], 0xcd8619d8, seconds);
    let marker = b
        .iter()
        .find(|m| application(m).is_some_and(|g| g.definition == Def::RebootCooldown.as_raw()))
        .unwrap();
    assert_eq!(
        assert_grant(marker, Def::RebootCooldown, OWNER, OWNER, seconds),
        instance + 1
    );
    walk(&mut d, 3);
    for m in snapshots(&mut d).await {
        let g = active(&m, OWNER, Def::RebootCooldown).unwrap();
        assert_eq!(
            (g.prefix.instance, g.expires),
            (instance + 1, Some(771 + seconds as u64 * TICK_HZ))
        );
        assert!(!m.actors[&OWNER].rebooting);
    }
}

#[tokio::test]
async fn unlearned_termination_uses_the_first_recharge_interval() {
    reboot_recharge(CasualAral, 0, 85., 2084).await;
}

#[tokio::test]
async fn fold_second_termination_rank_recharges_in_seventy_five_seconds() {
    reboot_recharge(SoloBotsFold, 2, 75., 2096).await;
}

#[tokio::test]
async fn aral_overdrive_restarts_the_perk_after_sixty_five_seconds() {
    reboot_recharge(CasualAral, 3, 65., 2084).await;
}

#[tokio::test]
async fn fold_termination_kill_updates_capacity_before_actor_undead() {
    let mut d = Duel::new(SoloBotsFold, "Alpha", 2.);
    d.order(Command::Cast {
        slot: AbilitySlot::C,
        target: CastTarget::SelfCast,
    });
    walk(&mut d, 59);
    // Just short of the level after the last periodic income tick.
    {
        let mut r = d.seat.room.lock().unwrap();
        let xp = r.world.native_xp_required(1).unwrap();
        r.world.entities.set_xp(0, xp - 1.);
        r.world.entities.set_hp(d.enemy, 1.);
    }
    walk(&mut d, 1);
    let b = batch(&d.seat, 762);
    let order: Vec<_> = b
        .iter()
        .filter_map(|m| m.known_opcode())
        .filter(|op| {
            matches!(
                op,
                Opcode::ActorDeath | Opcode::LevelUp | Opcode::ActorUndead
            )
        })
        .collect();
    assert_eq!(
        order,
        [Opcode::ActorDeath, Opcode::LevelUp, Opcode::ActorUndead]
    );
    let i = b.iter().position(|m| m.is(Opcode::ActorUndead)).unwrap();
    let growth: Vec<_> = b[..i]
        .iter()
        .filter_map(ResourceChange::read)
        .filter(|r| r.resource() == ActorResource::AlternateHp)
        .map(|r| (r.actor, r.set_mode, r.value, r.flags))
        .collect();
    assert_eq!(growth, [(OWNER, 1, 781.8182, [1, 0])]);
    assert_eq!(
        assert_grant(&b[i + 1], Def::Rebooting, OWNER, OWNER, 3.5),
        2096
    );
    for m in snapshots(&mut d).await {
        let a = &m.actors[&OWNER];
        assert_eq!(
            (a.level, a.rebooting, a.hp, a.max_alt_hp),
            (2., true, 781.8182, 781.8182)
        );
        assert_eq!(m.actors[&ENEMY].hp, 0.);
        assert_eq!(
            active(&m, OWNER, Def::Rebooting).unwrap().expires,
            Some(832)
        );
    }
}

fn rise_flask() -> Client {
    let (rooms, _, room, _, _) = confirm_seeded_solo_room(
        SoloBots.as_str(),
        Some(["Inara", "Idris", "Ringo", "Lance", "Lyra", "Gwen"]),
        None,
        Some(FIRST_SEED),
    );
    {
        let mut r = room.lock().unwrap();
        r.world.tick = 700;
        for i in heroes(&r).collect::<Vec<_>>() {
            r.world.entities[i].bot = false;
        }
        r.world.entities.set_position(0, Position { x: 0., y: 0. });
        r.world.entities.set_position(1, Position { x: 3., y: 0. });
        r.world.entities.set_ability_ranks(1, [1, 1, 1]);
        r.world.entities.set_hp(0, 500.);
    }
    let mut c = Client::from_room(SoloBots, rooms, room);
    c.step(&[]);
    c.step(&[(
        2,
        Command::Cast {
            slot: AbilitySlot::C,
            target: CastTarget::Entity(1),
        },
    )]);
    for _ in 0..11 {
        c.step(&[]);
    }
    c.step(&[
        (1, Command::ActivateHealingFlask { instance: 2000 }),
        (2, point(AbilitySlot::C, 2.)),
    ]);
    c
}

#[tokio::test]
async fn rise_inara_flask_barrier_precedes_the_shimmer_recast_impact() {
    let c = rise_flask();
    let b = batch(&c, 714);
    let i = b
        .iter()
        .position(|m| {
            ResourceChange::read(m).is_some_and(|r| r.resource() == ActorResource::Barrier)
        })
        .unwrap();
    delta(&b[i], ActorResource::Barrier, 115.);
    assert_eq!(
        assert_grant(&b[i + 1], Def::RiverCombatLockout, u32::MAX, OWNER, 5.),
        0x510001
    );
    let h = hit(&b[i + 2]).unwrap();
    assert_eq!(
        assert_grant(&b[i + 3], Def::IdrisStaminaPaused, ENEMY, ENEMY, 2.2),
        30012
    );
    assert_eq!(
        assert_grant(&b[i + 4], Def::ItemHealingFlask, OWNER, OWNER, 5.),
        4194671
    );
    assert_eq!(
        (h.source, h.target, h.operand, h.word, h.byte, h.flag),
        (ENEMY, OWNER, -52.083332, 10, 1, 0)
    );
    assert_eq!(c.model.actors[&OWNER].barrier, 115. - 52.083332);
    let g = active(&c.model, OWNER, Def::ItemHealingFlask).unwrap();
    assert_eq!((g.prefix.instance, g.expires), (4194671, Some(814)));
}

#[tokio::test]
async fn rise_rejoin_keeps_only_unspent_flask_until_shimmer_lands() {
    let mut c = rise_flask();
    let (live, seek) = c.keyframe_models();
    c.disconnect();
    c.connect();
    for m in [&live, &seek, &c.model] {
        let a = &m.actors[&OWNER];
        assert_eq!(a.barrier, 115. - 52.083332);
        assert_eq!(
            active(m, OWNER, Def::ItemHealingFlask)
                .unwrap()
                .prefix
                .instance,
            4194671
        );
    }
    for _ in 0..4 {
        c.step(&[]);
    }
    assert_eq!(
        impacts(&c, ENEMY, OWNER),
        [
            (706, -1., 16, 2, 0),
            (714, -52.083332, 10, 1, 0),
            (718, -189.42308, 10, 0, 0)
        ]
    );
    assert_eq!(c.model.actors[&OWNER].barrier, 0.);
}

async fn hellrazor(rank: u8, stacks: u32, damage: f32, stun: f32, slow: f32) {
    let mut d = Duel::new(SoloBotsFold, "Hero009", 3.);
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_ability_ranks(0, [1, 1, rank]);
    d.order(point(AbilitySlot::C, 4.));
    walk(&mut d, 2);
    let b = batch(&d.seat, 704);
    let i = b
        .iter()
        .position(|m| hit(m).is_some_and(|h| h.source == OWNER))
        .unwrap();
    assert_eq!(impacts(&d.seat, OWNER, ENEMY), [(704, damage, 10, 1, 0)]);
    let grants: Vec<_> = b[..i]
        .iter()
        .filter_map(application)
        .filter(|g| g.target == ENEMY && g.source == OWNER)
        .map(|g| (g.definition, g.instance, g.duration_bits))
        .collect();
    assert_eq!(
        grants,
        [
            (
                Def::Stunned.as_raw(),
                4194820,
                BuffPrefix::truncated_duration_bits(stun)
            ),
            (
                Def::KrulShadowsEmpowerMeSlow.as_raw(),
                4194822,
                BuffPrefix::truncated_duration_bits(slow)
            )
        ]
    );
    let debuff = Def::KrulSpectralSmiteDebuff;
    let j = b
        .iter()
        .position(|m| application(m).is_some_and(|g| g.definition == debuff.as_raw()))
        .unwrap();
    assert!(j > i);
    assert_eq!(assert_grant(&b[j], debuff, OWNER, ENEMY, 4.), 4194863);
    let s = b[j + 1].buff_stack().unwrap();
    assert_eq!((s.target, s.instance, s.count), (ENEMY, 4194863, stacks));
    for m in snapshots(&mut d).await {
        let g = active(&m, ENEMY, debuff).unwrap();
        assert_eq!(
            (g.prefix.source, g.stacks, g.expires),
            (OWNER, stacks, Some(784))
        );
    }
}

#[tokio::test]
async fn first_hellrazor_applies_two_stacks_after_the_crystal_hit() {
    hellrazor(1, 2, -104.166664, 0.8, 2.6).await;
}

#[tokio::test]
async fn overdriven_hellrazor_preserves_all_four_stacks_on_restoration() {
    hellrazor(3, 4, -270.83334, 1., 4.).await;
}

fn guard_hits(cp: f32) -> Vec<(u64, f32, u16, u8, u8)> {
    let mut d = Duel::new(SoloBotsFold, "Grace", 3.);
    d.seat.room.lock().unwrap().world.entities[0]
        .item_stats
        .crystal = cp;
    d.order(Command::Cast {
        slot: AbilitySlot::A,
        target: CastTarget::Entity(d.victim),
    });
    d.seat.step(&[(d.victim, Command::Attack(d.source))]);
    walk(&mut d, 40);
    impacts(&d.seat, ENEMY, OWNER)
}

#[tokio::test]
async fn grace_guard_reduces_each_basic_by_the_loaded_crystal_ratio() {
    for (cp, damage) in [(0., -30.044443), (100., -27.155558)] {
        assert_eq!(
            guard_hits(cp),
            [707, 724, 741].map(|t| (t, damage, 5, 0, 0))
        );
    }
}

#[tokio::test]
async fn grace_guard_stops_scaling_at_two_hundred_forty_crystal() {
    for cp in [240., 400.] {
        assert_eq!(
            guard_hits(cp),
            [707, 724, 741].map(|t| (t, -23.11111, 5, 0, 0))
        );
    }
}

#[tokio::test]
async fn fold_reza_dash_recharges_after_ten_ticks_with_one_charge_left() {
    let mut d = Duel::new(SoloBotsFold, "Reza", 3.);
    d.order(point(AbilitySlot::B, 4.));
    walk(&mut d, 1);
    let b = batch(&d.seat, 703);
    let i = b.iter().position(|m| m.is(Opcode::ModifyCooldown)).unwrap();
    cooldown(&b[i], 0xaf1bdced, 0.5);
    charges(&b[i + 1], 1, 1);
    assert_eq!(
        d.seat
            .room
            .lock()
            .unwrap()
            .world
            .actor_cooldowns(d.source)
            .unwrap()[1],
        713
    );
    assert_eq!(
        impacts(&d.seat, OWNER, ENEMY),
        [(703, -66.666664, 10, 1, 0)]
    );
    for m in snapshots(&mut d).await {
        assert_eq!(m.actors[&OWNER].charges[&1], 1);
        let g = active(&m, OWNER, Def::RezaBEmpoweredAttack).unwrap();
        assert_eq!((g.prefix.source, g.expires), (OWNER, Some(763)));
    }
}

#[tokio::test]
async fn blitz_baron_mortar_uses_one_of_two_tubes_on_release() {
    let mut d = Duel::new(BlitzBotsSolo, "Baron", 3.);
    assert_eq!(d.seat.model.actors[&OWNER].charges[&1], 2);
    d.order(point(AbilitySlot::A, 4.));
    walk(&mut d, 3);
    let b = batch(&d.seat, 705);
    let i = b.iter().position(|m| m.is(Opcode::ModifyCooldown)).unwrap();
    cooldown(&b[i], 0x865ec0c2, 5.);
    let energy = ResourceChange::read(&b[i + 1]).unwrap();
    assert_eq!(
        (
            energy.actor,
            energy.resource(),
            energy.set_mode,
            energy.value
        ),
        (OWNER, ActorResource::Energy, 1, 660.)
    );
    let g = application(&b[i + 2]).unwrap();
    assert!(b[i + 3].is(Opcode::FirePointProjectile));
    assert_eq!(
        (
            g.target,
            g.source,
            g.definition,
            g.instance,
            g.duration_bits
        ),
        (
            OWNER,
            OWNER,
            Def::BaronPerkAAlternateTubes.as_raw(),
            30001,
            0xbc00
        )
    );
    let [_, seek, obs, rejoin] = snapshots(&mut d).await;
    for m in [seek, obs, rejoin] {
        assert_eq!(m.actors[&OWNER].charges[&1], 1);
    }
}

#[path = "world_continuity.rs"]
mod world_continuity;

#[tokio::test]
async fn aral_departure_restarts_seven_times_then_decays_off_the_platform() {
    let mut d = Duel::new(CasualAral, "Lance", 3.);
    let ev = d
        .seat
        .room
        .lock()
        .unwrap()
        .world
        .apply_true_damage(d.source, 100000.);
    publish(&mut d.seat, ev);
    walk(&mut d, 248);
    let spawn = batch(&d.seat, 950)
        .iter()
        .find(|m| m.is(Opcode::ActorRespawn))
        .unwrap();
    assert_eq!(
        ActorRespawnBody::read_body(&spawn.body).unwrap().actor,
        OWNER
    );
    // Leave before the platform can refresh the longer opening speed.
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(0, Position { x: -12., y: 0. });
    let mut pulses = vec![];
    let def = Def::SpawnStageMidMatchSpeedBoost;
    for age in 1..=140 {
        walk(&mut d, 1);
        for m in batch(&d.seat, 950 + age) {
            if application(m).is_some_and(|g| g.target == OWNER && g.definition == def.as_raw()) {
                pulses.push((age, assert_grant(m, def, OWNER, OWNER, 5.)));
            }
        }
        let r = d.seat.room.lock().unwrap();
        let remaining = pulses.last().map_or(0, |(start, _)| 100 + start - age);
        assert_eq!(
            r.world.aral_respawn_speed_remaining_ticks(d.source),
            remaining
        );
        let speed = r.world.actor_move_speed_snapshot(0);
        assert_eq!(
            (speed.base, speed.flat_bonus, speed.effective),
            (3.9, 0.5, 4.4 + 2.05 * remaining as f32 / 100.)
        );
    }
    assert_eq!(
        pulses,
        [
            (4, 100013),
            (11, 100014),
            (17, 100015),
            (23, 100016),
            (29, 100017),
            (35, 100018),
            (40, 100019)
        ]
    );
    // The seven wire grants refresh the first client handle.
    let last = active(&d.seat.model, OWNER, def).unwrap();
    assert_eq!((last.prefix.instance, last.expires), (100013, Some(1090)));
    walk(&mut d, 3);
    assert!(active(&d.seat.model, OWNER, def).is_none());
}

#[tokio::test]
async fn banishing_kick_replaces_a_dash_without_stopping_the_new_route() {
    use halcyon_sim::{DisplacementLock, ForcedMoveInterruption, ForcedMoveKind};
    let mut d = Duel::new(CasualAral, "Inara", 3.);
    let origin = Position { x: 3., y: 0. };
    let landing = Position { x: 6., y: 0. };
    publish(
        &mut d.seat,
        vec![
            CombatEvent::ForcedMove {
                actor: 2,
                source: 2,
                kind: ForcedMoveKind::Dash,
                origin,
                destination: Position { x: -3., y: 0. },
                speed: 10.,
                height: 0.,
                duration_seconds: 0.6,
                lock: None,
            }
            .into(),
        ],
    );
    assert!(d.seat.model.actors[&ENEMY].dashing);
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(1, landing);
    publish(
        &mut d.seat,
        vec![
            CombatEvent::ForcedMove {
                actor: 2,
                source: 1,
                kind: ForcedMoveKind::Knockback,
                origin,
                destination: landing,
                speed: 30.,
                height: 10.,
                duration_seconds: 0.1,
                lock: Some(DisplacementLock {
                    instance: 5000,
                    stun: None,
                }),
            }
            .into(),
            CombatEvent::ForcedMoveInterrupted {
                actor: 2,
                position: origin,
                reason: ForcedMoveInterruption::Knockback,
            }
            .into(),
        ],
    );
    let b = batch(&d.seat, 703);
    assert!(!b.iter().any(|m| m.is(Opcode::StopActor)));
    let i = b.iter().position(|m| m.is(Opcode::AutoMoveTo)).unwrap();
    let f = b[i].forced_move().unwrap();
    assert_eq!(
        (f.actor, f.mode, f.speed, f.destination),
        (
            ENEMY,
            ForcedMoveMode::Knockback,
            30.,
            [6., f32::from_bits(0x3d192e1f), 0.]
        )
    );
    assert!(b[i + 2].is(Opcode::AutoActorBounce));
    let bounce = ActorBounceBody::read_exact_or_padded(&b[i + 2].body).unwrap();
    assert_eq!(
        (bounce.actor, bounce.height, bounce.duration, bounce.enabled),
        (ENEMY, 10., 1., 1)
    );
    for m in [&b[i + 1], &b[i + 3]] {
        assert!(m.is(Opcode::MoveToCorrection));
        let p = PositionBody::read_body(&m.body).unwrap();
        assert_eq!((p.actor, p.x, p.y), (ENEMY, 3., 0.));
    }
    assert_eq!(
        assert_grant(&b[i + 4], Def::DisplacementLock, OWNER, ENEMY, 0.1),
        5000
    );
    assert_eq!(
        assert_grant(&b[i + 5], Def::DisplacementInterruption, ENEMY, ENEMY, 0.5),
        30000
    );
    walk(&mut d, 3);
    let [live, seek, observer, rejoin] = snapshots(&mut d).await;
    assert_eq!(live.actors[&ENEMY].position[0], 3.);
    for m in [seek, observer, rejoin] {
        assert_eq!(m.actors[&ENEMY].position, f.destination);
        assert!(m.actors[&ENEMY].settled);
    }
}

#[tokio::test]
async fn fold_ignited_goop_replaces_both_handles_then_only_burn_ticks_remain() {
    let mut d = Duel::new(SoloBotsFold, "Hero010", 3.);
    d.order(point(AbilitySlot::B, 3.));
    walk(&mut d, 10);
    d.order(point(AbilitySlot::A, 6.));
    walk(&mut d, 100);
    for (index, tick) in (721..=813).step_by(4).enumerate() {
        let b = batch(&d.seat, tick);
        let id = 30008 + 2 * index as u32;
        let pair: Vec<_> = b
            .iter()
            .filter_map(application)
            .filter(|g| g.target == ENEMY && g.source == OWNER)
            .map(|g| (g.definition, g.instance, g.duration_bits))
            .collect();
        assert_eq!(
            pair,
            [
                (Def::SkaarfBurn.as_raw(), id + 1, 0x4400),
                (Def::SkaarfBurningGoopSlow.as_raw(), id, 0x3666)
            ]
        );
        let contact = b
            .iter()
            .position(|m| hit(m).is_some_and(|h| h.target == ENEMY && h.word == 10))
            .unwrap();
        assert!(b[contact + 1].is(Opcode::ApplyBuffExtended));
        assert_eq!(
            assert_grant(&b[contact + 1], Def::SkaarfBurn, OWNER, ENEMY, 4.),
            id + 1
        );
        let slow = b
            .iter()
            .position(|m| application(m).is_some_and(|g| g.instance == id))
            .unwrap();
        assert!(b[slow].is(Opcode::ApplyBuffCompact));
    }
    let g = active(&d.seat.model, ENEMY, Def::SkaarfBurn).unwrap();
    assert_eq!((g.prefix.instance, g.expires), (30055, Some(893)));
    walk(&mut d, 83);

    let mut expected = vec![(717, -50., 10, 1, 0), (717, -62.5, 10, 1, 0)];
    for t in 721..=896 {
        if t <= 813 && (t - 721) % 4 == 0 {
            expected.push((t, -6.6666665, 10, 1, 0));
        }
        if (727..=893).contains(&t) && (t - 727) % 10 == 0 {
            expected.push((t, -5., 16, 1, 0));
        }
    }
    // The final refresh at 813 leaves six ticks after the last full pulse.
    expected.push((893, -3., 16, 1, 0));
    assert_eq!(impacts(&d.seat, OWNER, ENEMY), expected);
    assert!(active(&d.seat.model, ENEMY, Def::SkaarfBurn).is_none());
}

#[tokio::test]
async fn aral_goop_keeps_the_burn_clock_across_lost_sight() {
    let (mut c, _) = replay_client("aral_skaarf_spawn_interrupt");
    while c.history.last().unwrap().0 < 400 {
        c.step(&[]);
    }
    let mut burns = vec![];
    for (t, b) in &c.history {
        if *t < 278 {
            continue;
        }
        for m in b {
            if application(m)
                .is_some_and(|g| g.target == ENEMY && g.definition == Def::SkaarfBurn.as_raw())
            {
                burns.push((*t, assert_grant(m, Def::SkaarfBurn, OWNER, ENEMY, 4.)));
            }
        }
    }
    assert_eq!(
        burns,
        (0..21)
            .map(|n| (278 + 4 * n, 30015 + 2 * n as u32))
            .collect::<Vec<_>>()
    );
    let tail: Vec<_> = impacts(&c, OWNER, ENEMY)
        .into_iter()
        .filter(|h| h.0 >= 358)
        .collect();
    assert_eq!(
        tail,
        [
            (358, -6.130268, 10, 1, 0),
            (360, -9.961686, 16, 1, 0),
            (370, -9.961686, 16, 1, 0),
            (380, -9.961686, 16, 1, 0),
            (390, -9.961686, 16, 1, 0),
            (400, -9.961686, 16, 1, 0)
        ]
    );
    let g = active(&c.model, ENEMY, Def::SkaarfBurn).unwrap();
    assert_eq!((g.prefix.instance, g.expires), (30055, Some(438)));
}

#[path = "delivery_boundaries.rs"]
mod delivery_boundaries;

#[path = "overlaps.rs"]
mod overlaps;

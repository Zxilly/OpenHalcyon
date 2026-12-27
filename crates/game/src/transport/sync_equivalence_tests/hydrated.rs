//! Native preparation, payment and contact boundaries in the four delivery paths.
use super::*;
use AbilitySlot::{A, B, C};
use halcyon_sim::{BasicItem, ItemTarget, Kind};

fn self_cast(q: KnownQueue, hero: &str, slot: AbilitySlot, distance: f32) -> Duel {
    let mut d = Duel::new(q, hero, distance);
    d.order(Command::Cast {
        slot,
        target: CastTarget::SelfCast,
    });
    d
}

fn target_play(m: &Message, target: u32, selector: u8) {
    assert!(m.is(Opcode::PlayTargetAbility));
    let p = PlayTargetAbilityBody::read_exact_or_padded(&m.body).unwrap();
    assert_eq!((p.actor, p.target, p.selector), (OWNER, target, selector));
}

fn point_play(m: &Message, selector: u8, coordinates: [f32; 3]) {
    assert!(m.is(Opcode::PlayPointAbility));
    let p = PlayPointAbilityBody::read_exact_or_padded(&m.body).unwrap();
    assert_eq!(
        (p.actor, p.selector, p.coordinates.map(f32::to_bits)),
        (OWNER, selector, coordinates.map(f32::to_bits))
    );
}

fn absolute(m: &Message, resource: ActorResource, value: f32) {
    assert!(m.is(Opcode::ModifyActorResource));
    let c = ResourceChange::read(m).unwrap();
    assert_eq!(
        (c.actor, c.resource(), c.set_mode, c.value.to_bits()),
        (OWNER, resource, 1, value.to_bits())
    );
}

// The seat and seek use the simulation handle. The observer learns the
// reservation on the wire. Rejoining restores both identifiers to the seat.
fn restored(
    views: &[WireClientModel; 4],
    actor: u32,
    def: Def,
    logical: u32,
    wire: u32,
    expires: [u64; 4],
) {
    for ((m, (id, sent)), end) in views
        .iter()
        .zip([
            (logical, wire),
            (logical, logical),
            (wire, wire),
            (logical, wire),
        ])
        .zip(expires)
    {
        let b = active(m, actor, def).unwrap();
        assert_eq!(
            (
                b.prefix.target,
                b.prefix.source,
                b.prefix.instance,
                b.wire_instance,
                b.expires
            ),
            (actor, OWNER, id, sent, Some(end)),
            "{def:?}"
        );
    }
}

async fn bars(
    d: &mut Duel,
    actor: u32,
    hp: f32,
    energy: f32,
    barrier: f32,
) -> [WireClientModel; 4] {
    let views = snapshots(d).await;
    for m in &views {
        let a = &m.actors[&actor];
        assert_eq!(
            [a.hp, a.energy, a.barrier].map(f32::to_bits),
            [hp, energy, barrier].map(f32::to_bits)
        );
    }
    views
}

fn charge() -> Duel {
    let mut d = Duel::new(BlitzBotsSolo, "Alpha", 3.);
    d.order(Command::Cast {
        slot: B,
        target: CastTarget::Entity(d.victim),
    });
    d
}

#[tokio::test]
async fn blitz_charge_pays_hp_before_dash_and_starts_a_five_second_cooldown() {
    let d = charge();
    let b = batch(&d.seat, 702);
    target_play(&b[0], ENEMY, 1);
    assert_eq!(assert_grant(&b[1], Def::Revealed, OWNER, OWNER, 2.2), 30000);
    delta(&b[2], ActorResource::Hp, -41.053604);
    assert_eq!(
        assert_grant(&b[3], Def::AlphaThrusterPfx, OWNER, OWNER, 0.1),
        30001
    );
    let dash = b[4].forced_move().unwrap();
    assert_eq!(
        (dash.actor, dash.mode, dash.speed, dash.destination),
        (
            OWNER,
            ForcedMoveMode::Dash,
            16.,
            [1.1, f32::from_bits(0x3be7a8f8), 0.]
        )
    );
    cooldown(&b[5], 0xb4dc2957, 5.);
    assert!(impacts(&d.seat, OWNER, ENEMY).is_empty());
}

#[tokio::test]
async fn blitz_overload_clocks_start_on_the_two_part_hit() {
    let mut d = charge();
    through(&mut d, 710);
    assert_eq!(
        impacts(&d.seat, OWNER, ENEMY),
        [(703, -73.37648, 5, 0, 0), (703, -13.414175, 10, 1, 0)]
    );
    let views = bars(&mut d, ENEMY, 1804.2094, 537., 0.).await;
    for (i, def, id, wire) in [
        (10, Def::AlphaCoreOverloadStacksBuff, 4194631, 7089),
        (11, Def::AlphaCoreOverloadStacksDebuff, 4194666, 7090),
    ] {
        assert_eq!(
            assert_grant(&batch(&d.seat, 703)[i], def, OWNER, OWNER, 8.),
            id
        );
        restored(&views, OWNER, def, id, wire, [863; 4]);
    }
}

fn termination() -> Duel {
    self_cast(CasualAral, "Alpha", C, 3.)
}

#[tokio::test]
async fn termination_sets_one_hp_before_granting_the_full_barrier() {
    let d = termination();
    let b = batch(&d.seat, 702);
    target_play(&b[0], u32::MAX, 2);
    assert_eq!(
        assert_grant(&b[2], Def::AlphaSelfDestruct, OWNER, OWNER, 3.),
        30001
    );
    assert_eq!(
        assert_grant(
            &b[3],
            Def::AlphaSelfDestructSelfSpeedBoost,
            OWNER,
            OWNER,
            1.5
        ),
        4194690
    );
    absolute(&b[5], ActorResource::Hp, 1.);
    delta(&b[6], ActorResource::Barrier, 400.);
}

#[tokio::test]
async fn termination_handoff_keeps_the_barrier_until_the_slow_ends() {
    let mut d = termination();
    through(&mut d, 732);
    assert_eq!(
        assert_grant(
            &batch(&d.seat, 732)[0],
            Def::AlphaSelfDestructSelfSlow,
            OWNER,
            OWNER,
            1.5
        ),
        4194691
    );
    let views = bars(&mut d, OWNER, 74.179504, 0., 400.).await;
    restored(&views, OWNER, Def::AlphaSelfDestruct, 30001, 7025, [762; 4]);
    restored(
        &views,
        OWNER,
        Def::AlphaSelfDestructSelfSlow,
        4194691,
        7029,
        [762; 4],
    );
    assert_eq!(
        active(&views[0], OWNER, Def::AlphaSelfDestructSelfSpeedBoost)
            .unwrap()
            .expires,
        Some(732)
    );
    for m in &views[1..] {
        assert!(active(m, OWNER, Def::AlphaSelfDestructSelfSpeedBoost).is_none());
    }
}

#[tokio::test]
async fn termination_recast_removes_the_exact_barrier_after_cancelling_three_slots() {
    let mut d = termination();
    through(&mut d, 769);
    let b = batch(&d.seat, 762);
    target_play(&b[1], u32::MAX, 4);
    assert_eq!(assert_grant(&b[2], Def::Revealed, OWNER, OWNER, 2.2), 30002);
    for (m, slot) in b[3..6].iter().zip([0u32, 3, 1]) {
        assert!(m.is(Opcode::CancelAbility));
        let c = CancelAbilityBody::read_exact_or_padded(&m.body).unwrap();
        assert_eq!(
            (c.actor, c.reference, c.cancel_shared, c.is_item),
            (OWNER, slot, 0, 0)
        );
    }
    delta(&b[7], ActorResource::Barrier, -400.);
    bars(&mut d, OWNER, 165.10196, 0., 0.).await;
}

fn feint() -> Duel {
    let mut d = interruptions::rise("Blackfeather");
    d.order(Command::Cast {
        slot: A,
        target: CastTarget::Entity(d.victim),
    });
    d
}

#[tokio::test]
async fn rise_rank_five_feint_delays_focus_payment_until_dash() {
    let mut d = feint();
    target_play(&batch(&d.seat, 702)[0], RISE_VICTIM, 0);
    through(&mut d, 704);
    absolute(
        &batch(&d.seat, 704)[0],
        ActorResource::SecondaryResource,
        100.,
    );
    assert!(impacts(&d.seat, OWNER, RISE_VICTIM).is_empty());
    walk(&mut d, 1);
    let b = batch(&d.seat, 705);
    let dash = b[8].forced_move().unwrap();
    assert_eq!(
        (dash.actor, dash.speed, dash.destination),
        (OWNER, 30., [2., 0.059995804, 0.])
    );
    cooldown(&b[10], 0xc23a943a, 7.);
    assert_eq!(
        assert_grant(&b[11], Def::BlackfeatherSpeedBoost, OWNER, OWNER, 3.),
        4194579
    );
    absolute(&b[12], ActorResource::SecondaryResource, 40.);
}

#[tokio::test]
async fn rise_feint_bonus_hit_preserves_separate_speed_and_heartthrob_handles() {
    let mut d = feint();
    through(&mut d, 712);
    assert_eq!(
        impacts(&d.seat, OWNER, RISE_VICTIM),
        [(705, -256.8, 5, 0, 0), (705, -51.359997, 5, 0, 0)]
    );
    let views = bars(&mut d, RISE_VICTIM, 419.84003, 404., 0.).await;
    restored(
        &views,
        OWNER,
        Def::BlackfeatherSpeedBoost,
        4194579,
        7035,
        [765, 766, 766, 766],
    );
    restored(
        &views,
        RISE_VICTIM,
        Def::BlackfeatherHeartThrob,
        4195881,
        7038,
        [785, 786, 786, 786],
    );
}

fn bloodsong() -> Duel {
    self_cast(SoloBotsFold, "Glaive", C, 5.3)
}

#[tokio::test]
async fn fold_bloodsong_reaches_a_hero_near_the_outer_edge() {
    let mut d = bloodsong();
    target_play(&batch(&d.seat, 702)[0], u32::MAX, 3);
    through(&mut d, 704);
    assert!(impacts(&d.seat, OWNER, ENEMY).is_empty());
    walk(&mut d, 1);
    let b = batch(&d.seat, 705);
    cooldown(&b[7], 0x1fcee4d6, 16.);
    absolute(&b[8], ActorResource::Energy, 255.);
    assert_eq!(
        impacts(&d.seat, OWNER, ENEMY),
        [(705, -58.333332, 10, 1, 0)]
    );
}

#[tokio::test]
async fn fold_bloodsong_pays_both_smaller_hits_once_after_rejoin() {
    let mut d = bloodsong();
    through(&mut d, 706);
    d.seat.disconnect();
    d.seat.connect();
    through(&mut d, 714);
    assert_eq!(
        impacts(&d.seat, OWNER, ENEMY),
        [
            (705, -58.333332, 10, 1, 0),
            (709, -16.666666, 10, 1, 0),
            (711, -8.333333, 10, 1, 0)
        ]
    );
    bars(&mut d, ENEMY, 655.6667, 273., 0.).await;
}

#[tokio::test]
async fn blitz_holy_nova_debits_before_the_stun() {
    let mut d = self_cast(BlitzBotsSolo, "Grace", B, 3.4);
    target_play(&batch(&d.seat, 702)[0], u32::MAX, 1);
    through(&mut d, 713);
    let b = batch(&d.seat, 713);
    cooldown(&b[0], 0x2885e4fb, 10.);
    absolute(&b[1], ActorResource::Energy, 468.);
    assert!(impacts(&d.seat, OWNER, ENEMY).is_empty());
    assert!(active(&d.seat.model, ENEMY, Def::Stunned).is_none());
}

#[tokio::test]
async fn blitz_holy_nova_stuns_before_contact_and_preserves_the_deadline() {
    let mut d = self_cast(BlitzBotsSolo, "Grace", B, 3.4);
    through(&mut d, 714);
    assert_eq!(
        assert_grant(&batch(&d.seat, 714)[8], Def::Stunned, OWNER, ENEMY, 1.),
        4194820
    );
    assert_eq!(
        impacts(&d.seat, OWNER, ENEMY),
        [(714, -140.84885, 10, 1, 0)]
    );
    let views = bars(&mut d, ENEMY, 1750.1511, 537., 0.).await;
    restored(&views, ENEMY, Def::Stunned, 4194820, 7088, [734; 4]);
}

#[tokio::test]
async fn ishtar_pays_energy_before_speed_and_slow() {
    let d = self_cast(CasualAral, "Ishtar", B, 3.4);
    let b = batch(&d.seat, 702);
    delta(&b[0], ActorResource::Energy, -60.);
    target_play(&b[1], u32::MAX, 1);
    assert_eq!(
        assert_grant(&b[11], Def::FlatSpeedBoost, OWNER, OWNER, 2.),
        4194579
    );
    assert_eq!(assert_grant(&b[12], Def::Slow, OWNER, ENEMY, 2.), 4194822);
    assert_eq!(impacts(&d.seat, OWNER, ENEMY), [(702, -30.55511, 10, 1, 0)]);
}

#[tokio::test]
async fn ishtar_speed_and_slow_expire_together_on_distinct_actors() {
    let mut d = self_cast(CasualAral, "Ishtar", B, 3.4);
    through(&mut d, 717);
    let views = bars(&mut d, ENEMY, 1140.445, 372., 0.).await;
    restored(&views, OWNER, Def::FlatSpeedBoost, 4194579, 7025, [742; 4]);
    restored(&views, ENEMY, Def::Slow, 4194822, 7026, [742; 4]);
}

fn kensei() -> Duel {
    let mut d = interruptions::rise("Kensei");
    d.order(point(C, 2.));
    d
}

#[tokio::test]
async fn rise_kensei_holds_the_dash_for_the_full_preparation() {
    let mut d = kensei();
    let b = batch(&d.seat, 702);
    delta(&b[0], ActorResource::Energy, -100.);
    point_play(&b[1], 2, [2., 0., 0.]);
    through(&mut d, 714);
    assert!(impacts(&d.seat, OWNER, RISE_VICTIM).is_empty());
    assert!(
        !records(&d.seat, 0)
            .iter()
            .any(|m| m.forced_move().is_some_and(|dash| dash.actor == OWNER))
    );
}

#[tokio::test]
async fn rise_kensei_dash_precedes_the_cooldown_and_river_hit() {
    let mut d = kensei();
    through(&mut d, 715);
    let b = batch(&d.seat, 715);
    let dash = b[7].forced_move().unwrap();
    assert_eq!(
        (dash.actor, dash.mode, dash.speed, dash.destination),
        (OWNER, ForcedMoveMode::Dash, 16., [2., 0.059995804, 0.])
    );
    cooldown(&b[9], 0x75496095, 70.);
    river_hit(b, 11, 5308416, -222.4, 5, 0);
    bars(&mut d, RISE_VICTIM, 505.6, 404., 0.).await;
}

fn mist() -> Duel {
    self_cast(SoloBotsFold, "Kestrel", B, 2.9)
}

#[tokio::test]
async fn fold_mist_charges_once_and_keeps_the_stealth_handle_while_arming() {
    let mut d = mist();
    through(&mut d, 712);
    let b = batch(&d.seat, 702);
    target_play(&b[9], u32::MAX, 1);
    cooldown(&b[13], 0x678ccd31, 10.);
    absolute(&b[14], ActorResource::Energy, 304.);
    let g = application(&b[15]).unwrap();
    assert_eq!(
        (g.definition, g.instance, g.duration_bits),
        (Def::KestrelStealth.as_raw(), 4194592, 0x3ccd)
    );
    let views = bars(&mut d, OWNER, 728., 304., 0.).await;
    restored(&views, OWNER, Def::KestrelStealth, 4194592, 7003, [727; 4]);
}

#[tokio::test]
async fn fold_armed_mist_stuns_then_pays_basic_and_trap_separately() {
    let mut d = mist();
    through(&mut d, 726);
    d.order(Command::Attack(d.victim));
    through(&mut d, 739);
    assert_eq!(
        assert_grant(&batch(&d.seat, 737)[2], Def::Stunned, OWNER, ENEMY, 0.8),
        4194820
    );
    assert_eq!(
        impacts(&d.seat, OWNER, ENEMY),
        [(737, -53.846153, 5, 0, 0), (737, -116.666664, 10, 1, 0)]
    );
    let views = bars(&mut d, ENEMY, 568.4872, 273., 0.).await;
    restored(
        &views,
        ENEMY,
        Def::Stunned,
        4194820,
        7030,
        [753, 754, 754, 754],
    );
}

fn charged_blast() -> Duel {
    let mut d = Duel::new(BlitzBotsSolo, "Kinetic", 3.);
    d.order(point(C, 3.));
    d
}

#[tokio::test]
async fn blitz_kinetic_launch_follows_the_one_second_channel() {
    let mut d = charged_blast();
    point_play(
        &batch(&d.seat, 702)[0],
        2,
        [3., f32::from_bits(0x3be7a8f8), 0.],
    );
    through(&mut d, 720);
    assert!(
        !records(&d.seat, 0)
            .iter()
            .any(|m| m.is(Opcode::FireProjectile))
    );
    walk(&mut d, 1);
    let b = batch(&d.seat, 721);
    cooldown(&b[0], 0x22c55a5d, 80.);
    absolute(&b[1], ActorResource::Energy, 229.);
    tracked(&b[2], 2200, 1043493024, 147, [17, 17, 18]);
}

#[tokio::test]
async fn blitz_kinetic_rejoin_in_flight_pays_only_the_homing_hit() {
    let mut d = charged_blast();
    through(&mut d, 722);
    assert!(impacts(&d.seat, OWNER, ENEMY).is_empty());
    d.seat.disconnect();
    d.seat.connect();
    through(&mut d, 732);
    assert_eq!(
        impacts(&d.seat, OWNER, ENEMY),
        [(723, -238.50404, 10, 1, 0)]
    );
    bars(&mut d, ENEMY, 1652.496, 537., 0.).await;
}

fn twirl() -> Duel {
    let mut d = interruptions::rise("Koshka");
    d.order(Command::Cast {
        slot: B,
        target: CastTarget::SelfCast,
    });
    d
}

#[tokio::test]
async fn rise_twirl_grants_barrier_only_after_the_river_contact() {
    let d = twirl();
    let b = batch(&d.seat, 702);
    delta(&b[9], ActorResource::Energy, -30.);
    target_play(&b[10], u32::MAX, 1);
    cooldown(&b[11], 0x69862fb2, 6.);
    river_hit(b, 20, 5308416, -50., 10, 1);
    delta(&b[21], ActorResource::Barrier, 25.);
}

#[tokio::test]
async fn rise_twirl_keeps_three_distinct_clocks_on_seek_and_attach() {
    let mut d = twirl();
    through(&mut d, 712);
    let views = bars(&mut d, OWNER, 711., 250., 25.).await;
    for (i, def, id, wire, seconds, end) in [
        (12, Def::KoshkaHeroicPerkBloodRush, 4194579, 7034, 3., 762),
        (13, Def::KoshkaBBarrier, 4194580, 7035, 2., 742),
        (14, Def::KoshkaTwirlEmpoweredAttacks, 4194583, 7036, 4., 782),
    ] {
        assert_eq!(
            assert_grant(&batch(&d.seat, 702)[i], def, OWNER, OWNER, seconds),
            id
        );
        restored(&views, OWNER, def, id, wire, [end; 4]);
    }
}

fn lions_might() -> Duel {
    let mut d = Duel::new(CasualAral, "Leo", 2.);
    d.order(point(C, 8.));
    through(&mut d, 709);
    d
}

#[tokio::test]
async fn leo_jump_delays_payment_and_pushes_before_stunning() {
    let d = lions_might();
    assert_eq!(impacts(&d.seat, OWNER, ENEMY), [(709, -298.6207, 5, 0, 0)]);
    let b = batch(&d.seat, 709);
    delta(&b[0], ActorResource::Energy, -100.);
    point_play(&b[1], 2, [8., 0.0373975, 0.]);
    let push = b[10].forced_move().unwrap();
    assert_eq!(
        (push.actor, push.speed, push.destination),
        (ENEMY, 14., [5.5, 0.0373975, 0.])
    );
    assert_eq!(assert_grant(&b[14], Def::Stunned, OWNER, ENEMY, 0.8), 585);
    assert_eq!(
        assert_grant(&b[33], Def::LeoCDashAndEmpower, OWNER, OWNER, 6.),
        4194640
    );
}

#[tokio::test]
async fn leo_stun_ends_before_both_speed_grants_and_empowerment() {
    let mut d = lions_might();
    walk(&mut d, 1);
    let views = bars(&mut d, ENEMY, 872.3793, 372., 0.).await;
    restored(&views, ENEMY, Def::Stunned, 585, 585, [725; 4]);
    restored(&views, OWNER, Def::FlatSpeedBoost, 4194579, 7026, [769; 4]);
    restored(
        &views,
        OWNER,
        Def::LeoPerkSpeedBoost,
        4194639,
        7028,
        [769; 4],
    );
    restored(
        &views,
        OWNER,
        Def::LeoCDashAndEmpower,
        4194640,
        7027,
        [829; 4],
    );
}

// Samuel's second shot uses the first cast's payment and origin.
fn malice() -> Duel {
    let mut d = Duel::new(SoloBotsFold, "Samuel", 3.);
    d.order(point(A, 8.));
    d
}

#[tokio::test]
async fn fold_first_bolt_sets_energy_then_launches_from_the_cast_origin() {
    let mut d = malice();
    point_play(
        &batch(&d.seat, 702)[0],
        1,
        [8., f32::from_bits(0x3be7a8f8), 0.],
    );
    through(&mut d, 706);
    let b = batch(&d.seat, 703);
    cooldown(&b[1], 0x81077edd, 4.);
    absolute(&b[2], ActorResource::Energy, 250.);
    directed(&b[3], 2200, 1043493024, 98, 17, 0., 30.);
    assert_eq!(
        assert_grant(&b[4], Def::FlatSpeedBoost, OWNER, OWNER, 1.),
        4194579
    );
    assert_eq!(impacts(&d.seat, OWNER, ENEMY), [(705, -50., 10, 1, 0)]);
    let views = bars(&mut d, ENEMY, 689., 273., 0.).await;
    restored(
        &views,
        OWNER,
        Def::FlatSpeedBoost,
        4194579,
        7001,
        [723, 724, 724, 724],
    );
}

#[tokio::test]
async fn fold_second_bolt_launches_twenty_ticks_later_without_another_payment() {
    let mut d = malice();
    through(&mut d, 728);
    directed(&batch(&d.seat, 723)[1], 2201, 1043493024, 98, 17, 0., 30.);
    let launches: Vec<_> = d
        .seat
        .history
        .iter()
        .flat_map(|(t, b)| {
            b.iter()
                .filter(|m| m.is(Opcode::FireDirectedProjectile))
                .map(move |_| *t)
        })
        .collect();
    assert_eq!(launches, [703, 723]);
    let energy: Vec<_> = d
        .seat
        .history
        .iter()
        .flat_map(|(t, b)| {
            b.iter()
                .filter_map(ResourceChange::read)
                .filter(|c| c.actor == OWNER && c.resource() == ActorResource::Energy)
                .map(move |c| (*t, c.set_mode, c.value))
        })
        .filter(|(t, _, _)| *t >= 702)
        .collect();
    assert_eq!(energy, [(703, 1, 250.), (720, 0, 3.949997)]);
    assert_eq!(
        impacts(&d.seat, OWNER, ENEMY),
        [(705, -50., 10, 1, 0), (725, -50., 10, 1, 0)]
    );
    bars(&mut d, ENEMY, 642.38, 273., 0.).await;
}

#[tokio::test]
async fn fold_rejoining_between_bolt_payments_keeps_the_intervening_regeneration() {
    let mut d = malice();
    through(&mut d, 715);
    d.seat.disconnect();
    d.seat.connect();
    through(&mut d, 728);
    assert_eq!(
        impacts(&d.seat, OWNER, ENEMY),
        [(705, -50., 10, 1, 0), (725, -50., 10, 1, 0)]
    );
    let regen = ResourceChange::read(&batch(&d.seat, 720)[23]).unwrap();
    assert_eq!(
        (regen.actor, regen.resource(), regen.set_mode, regen.value),
        (ENEMY, ActorResource::Hp, 0, 3.380005)
    );
    bars(&mut d, ENEMY, 642.38, 273., 0.).await;
}

fn reza() -> Duel {
    let (mut d, _) = Duel::with_setup(CasualAral, "Reza", 1.5, |w| w.entities.set_energy(0, 0.));
    {
        let mut r = d.seat.room.lock().unwrap();
        let e = &mut r.world.entities;
        e.set_ability_ranks(0, [0; 3]);
        e.set_position(3, Position { x: 1., y: 0. });
    }
    d.order(Command::Attack(d.victim));
    // A better target appears during the windup. Empty energy prevents
    // bot learning from switching the next attack to a spell.
    let mut r = d.seat.room.lock().unwrap();
    r.world.entities.set_hp(3, 1.);
    r.world.entities[0].bot = true;
    drop(r);
    d
}

#[tokio::test]
async fn reza_finishes_the_in_range_swing_before_switching_targets() {
    let mut d = reza();
    through(&mut d, 706);
    let b = batch(&d.seat, 702);
    target_play(&b[9], ENEMY, 8);
    assert_eq!(
        b[10],
        Message::position(u16::try_from(OWNER).unwrap(), 0., 0.)
    );
    assert_eq!(
        assert_grant(&b[11], Def::Revealed, OWNER, OWNER, 2.2),
        100001
    );
    assert!(!records(&d.seat, 0).iter().any(|m| {
        m.is(Opcode::CancelAbility)
            && CancelAbilityBody::read_exact_or_padded(&m.body)
                .unwrap()
                .actor
                == OWNER
    }));
    assert_eq!(impacts(&d.seat, OWNER, ENEMY), [(706, -71.17242, 5, 0, 0)]);
    assert!(impacts(&d.seat, OWNER, 1503).is_empty());
    bars(&mut d, ENEMY, 1099.8276, 372., 0.).await;
}

#[tokio::test]
async fn reza_second_selector_kills_the_new_target_after_one_recovery() {
    let mut d = reza();
    through(&mut d, 728);
    target_play(&batch(&d.seat, 718)[0], 1503, 9);
    assert_eq!(impacts(&d.seat, OWNER, ENEMY), [(706, -71.17242, 5, 0, 0)]);
    assert_eq!(impacts(&d.seat, OWNER, 1503), [(722, -67.57022, 5, 0, 0)]);
    let b = batch(&d.seat, 722);
    death(&b[3], 1503);
    delta(&b[15], ActorResource::SpendableGold, 375.);
    delta(&b[17], ActorResource::KillStreak, 1.);
    delta(&b[18], ActorResource::Experience, 3.8400004);
    for m in bars(&mut d, ENEMY, 1104.0176, 372., 0.).await {
        assert!(!m.actors[&1503].life.is_alive());
        assert_eq!(m.actors[&1503].hp, 0.);
    }
}

fn death(m: &Message, victim: u32) {
    assert!(m.is(Opcode::ActorDeath));
    assert_eq!(
        DeathBody::read_body(&m.body).unwrap(),
        DeathBody {
            victim,
            source: OWNER
        }
    );
}

async fn interrupt(hero: &str, def: Def, ready: u64, handle: u32, late: bool, damage: f32) {
    let mut d = opponents(hero);
    d.seat.step(&[(
        d.victim,
        Command::Cast {
            slot: A,
            target: CastTarget::SelfCast,
        },
    )]);
    let lethal = ready + u64::from(late);
    through(&mut d, lethal - 6);
    d.seat.room.lock().unwrap().world.entities.set_hp(1, 1.);
    d.order(Command::Attack(d.victim));
    through(&mut d, lethal);
    let grants: Vec<_> = d
        .seat
        .history
        .iter()
        .flat_map(|(t, b)| {
            b.iter()
                .filter_map(application)
                .filter(|g| g.target == ENEMY && g.definition == def.as_raw())
                .map(move |g| (*t, g.source, g.instance, g.duration_bits))
        })
        .collect();
    assert_eq!(
        grants,
        if late {
            vec![(ready, ENEMY, handle, 0xbc00)]
        } else {
            vec![]
        }
    );
    assert_eq!(impacts(&d.seat, OWNER, ENEMY), [(lethal, damage, 5, 0, 0)]);
    let b = batch(&d.seat, lethal);
    let i = b
        .iter()
        .position(|m| hit(m).is_some_and(|h| h.target == ENEMY && h.source == OWNER))
        .unwrap();
    death(&b[i + 1], ENEMY);
    for m in snapshots(&mut d).await {
        assert!(!m.actors[&ENEMY].life.is_alive());
        assert_eq!(m.actors[&ENEMY].hp, 0.);
        assert!(active(&m, ENEMY, def).is_none());
    }
}

#[tokio::test]
async fn super_punch_killed_on_completion_never_grants_the_indefinite_marker() {
    interrupt("Amael", Def::AmaelACharged, 730, 4194938, false, -76.206894).await;
}
#[tokio::test]
async fn super_punch_killed_one_tick_later_clears_the_witnessed_marker() {
    interrupt("Amael", Def::AmaelACharged, 730, 4194938, true, -76.206894).await;
}
#[tokio::test]
async fn tether_killed_on_completion_never_grants_the_indefinite_marker() {
    interrupt("Ylva", Def::YlvaACharged, 737, 4194910, false, -79.70398).await;
}
#[tokio::test]
async fn tether_killed_one_tick_later_clears_the_witnessed_marker() {
    interrupt("Ylva", Def::YlvaACharged, 737, 4194910, true, -79.70398).await;
}

async fn fraction(kind: halcyon_sim::HealKind, amount: f32) {
    use halcyon_sim::{CombatEvent, Event};
    let (mut d, _) = Duel::with_setup(CasualAral, "Churnwalker", 2., |w| {
        w.entities.set_hp(0, 500.)
    });
    let hp = 500. + amount;
    {
        let mut r = d.seat.room.lock().unwrap();
        r.world.entities.set_hp(0, hp);
        r.tick_with_command_events(vec![Event::Combat(CombatEvent::Heal {
            source: 1,
            target: 1,
            amount,
            kind,
            hp,
        })]);
    }
    d.seat.drain(702);
    let changes: Vec<_> = batch(&d.seat, 702)
        .iter()
        .filter_map(ResourceChange::read)
        .filter(|c| c.actor == OWNER && c.resource() == ActorResource::Hp)
        .collect();
    assert_eq!(
        changes,
        [ResourceChange {
            actor: OWNER,
            value: amount,
            index: ActorResource::Hp.raw(),
            set_mode: 0,
            flags: [1, 0]
        }]
    );
    for mut model in bars(&mut d, OWNER, hp, 476., 0.).await {
        // A later hit for the previous balance must leave the fraction
        // spendable. A zero bar would reject the next heal.
        let mut body = [0; ImpactBody::BODY_LEN];
        ImpactBody {
            target: OWNER,
            source: ENEMY,
            operand: -500.,
            word: 5,
            byte: 0,
            flag: 0,
        }
        .write_body(&mut body)
        .unwrap();
        model.ingest(&[Message::known(Opcode::HealthImpact, body)], 703);
        assert_eq!(model.actors[&OWNER].hp.to_bits(), amount.to_bits());
        model.ingest(&[changes[0].message()], 704);
        assert_eq!(model.actors[&OWNER].hp.to_bits(), (amount * 2.).to_bits());
    }
}
#[tokio::test]
async fn clipped_tether_heal_keeps_the_bar_alive_for_a_second_heal() {
    fraction(halcyon_sim::HealKind::Ability, 0.4501953).await;
}
#[tokio::test]
async fn fractional_ace_payment_survives_an_otherwise_lethal_hit() {
    fraction(halcyon_sim::HealKind::Ace, 0.3425293).await;
}

fn sprint_lane(witness: bool) -> (Duel, u32) {
    let (mut d, instance) = opponents_with_setup("Ardan", |w| {
        w.entities.set_gold(1, 5000);
        w.purchase(2, BasicItem::WarTreads)
            .unwrap()
            .granted
            .instance
    });
    let (lane, id) = loop {
        let r = d.seat.room.lock().unwrap();
        let e = &r.world.entities;
        if let Some(i) = (0..e.len())
            .find(|&i| e[i].kind == Kind::Minion && e[i].team == e[1].team && e.hp(i) > 0.)
        {
            break (i, e[i].id);
        }
        drop(r);
        assert!(d.tick() < 1500);
        walk(&mut d, 1);
    };
    let place = |d: &Duel, x| {
        let mut r = d.seat.room.lock().unwrap();
        let e = &mut r.world.entities;
        e.set_position(1, Position { x, y: 0. });
        e.set_position(lane, Position { x: x + 0.5, y: 0. });
    };
    place(&d, if witness { -18. } else { 40. });
    walk(&mut d, 1);
    d.seat.step(&[(
        d.victim,
        Command::ActivateItem {
            instance,
            target: ItemTarget::SelfCast,
        },
    )]);
    walk(&mut d, 5);
    place(&d, -18.);
    walk(&mut d, 1);
    (d, u32::from(crate::replication::messages::wire_id(id)))
}

async fn sprint_views(witness: bool, grant_tick: u64, bits: u16, wire: u32) {
    let (mut d, id) = sprint_lane(witness);
    assert_eq!((id, d.tick()), (2089, 769));
    let grants: Vec<_> = d
        .seat
        .history
        .iter()
        .flat_map(|(t, b)| {
            b.iter().enumerate().filter_map(move |(i, m)| {
                let g = application(m)?;
                if g.target != id || g.definition != Def::ItemWarTreadsSpeed.as_raw() {
                    return None;
                }
                assert!(m.is(Opcode::ApplyBuffCompact));
                Some((*t, i, g.source, g.instance, g.duration_bits))
            })
        })
        .collect();
    assert_eq!(
        grants,
        [(
            grant_tick,
            if witness { 3 } else { 2 },
            ENEMY,
            4345449,
            bits
        )]
    );
    let reveal = if witness {
        &batch(&d.seat, 762)[1]
    } else {
        &batch(&d.seat, 769)[5]
    };
    assert_eq!(*reveal, Message::actor_visibility(id, 1, 1, [5, 0]));
    for (m, (logical, sent)) in snapshots(&mut d).await.into_iter().zip([
        (4345449, wire),
        (4345449, 4345449),
        (wire, wire),
        (4345449, wire),
    ]) {
        let g = active(&m, id, Def::ItemWarTreadsSpeed).unwrap();
        assert_eq!(
            (
                g.prefix.source,
                g.prefix.instance,
                g.wire_instance,
                g.expires
            ),
            (ENEMY, logical, sent, Some(823))
        );
    }
}

#[tokio::test]
async fn witnessed_lane_sprint_keeps_the_full_three_seconds_without_replacement() {
    sprint_views(true, 763, 0x4200, 7031).await;
}

#[tokio::test]
async fn unseen_lane_sprint_resumes_only_the_remaining_fifty_four_ticks_on_reveal() {
    sprint_views(false, 769, 0x4166, 7032).await;
}

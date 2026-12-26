//! Interrupted casts and overlapping effects, seen by a seat and late viewers.
use super::*;
use crate::replication::{SeatTickFrame, mirror::ClientActorMirror};
use halcyon_protocol::{BuffMutation, ForcedMoveMode};
use halcyon_sim::{ActiveSimBuff, BasicItem, ForcedMoveKind, ItemTarget, SimBuffKind};

pub(super) fn walk(d: &mut Duel, n: usize) {
    for _ in 0..n {
        d.seat.step(&[]);
    }
}

pub(super) async fn snapshots(d: &mut Duel) -> [WireClientModel; 4] {
    let (live, seek) = d.seat.keyframe_models();
    let observer = d.observer().await;
    d.seat.disconnect();
    d.seat.connect();
    [live, seek, observer, d.seat.model.clone()]
}

fn field_clock(def: Def, creep: bool, refresh: Option<u64>, replacement: u64) {
    // Half precision 0.15 s lasts through the start of step four.
    let actor = if creep { 2731 } else { OWNER };
    let (source, instance) = if def == Def::SamuelBStandingInDarkField {
        (actor, 19054)
    } else {
        (ENEMY, if creep { 15429 } else { 15428 })
    };
    let spawn = if creep {
        EntitySpawnBody::new(266, EntitySpawnBody::MINION_SKIN, actor, 50, 2).encode()
    } else {
        HeroSpawnBody::new(EntityTemplate::Samuel.as_raw().into(), 0, actor, 1, 16).encode()
    };
    let pulse = BuffApplication {
        prefix: BuffPrefix {
            source,
            ..BuffPrefix::timed_self(actor, instance, def, 0.15)
        },
        extras: None,
        suffix: &[],
    }
    .to_message()
    .unwrap();
    let mut mirror = ClientActorMirror::default();
    let mut model = WireClientModel::default();
    model.ingest(std::slice::from_ref(&spawn), 0);
    mirror.observe_declaration(&spawn, 0, true);
    assert_eq!(application(&pulse).unwrap().duration_bits, 0x30cd);
    mirror.observe_sent(&pulse, 1);
    model.ingest(std::slice::from_ref(&pulse), 1);
    assert_eq!(model.actors[&actor].buffs[&instance].expires, Some(5));
    if let Some(t) = refresh {
        let update = BuffMutation {
            target: actor,
            instance,
            change: BuffChange::Duration(0.1),
            padding: &[],
        }
        .to_message()
        .unwrap();
        mirror.observe_sent(&update, t);
        model.ingest(&[update], t);
        assert_eq!(model.actors[&actor].buffs[&instance].expires, Some(t + 2));
    }
    let mut frame = SeatTickFrame::default();
    frame.phase4_impacts_health.push(pulse.clone());
    for _ in 0..2 {
        mirror.close_replaced_grants(replacement, &mut frame, &[def]);
    }
    let batch = frame.into_combined();
    let end = refresh.map_or(5, |t| t + 2);
    if replacement > 1 && replacement <= end {
        let cancel = BuffMutation {
            target: actor,
            instance,
            change: BuffChange::Cancel,
            padding: &[0; 6],
        }
        .to_message()
        .unwrap();
        assert_eq!(batch, [cancel, pulse]);
    } else {
        assert_eq!(batch, [pulse]);
    }
    model.ingest(&batch, replacement);
    let g = active(&model, actor, def).unwrap();
    assert_eq!(
        (g.prefix.instance, g.prefix.source, g.expires),
        (instance, source, Some(replacement + 4))
    );
}

#[test]
fn samuel_self_pulse_retires_at_fractional_boundary() {
    field_clock(Def::SamuelBStandingInDarkField, false, None, 5);
}
#[test]
fn samuel_expired_field_has_no_orphan_cancel() {
    field_clock(Def::SamuelBStandingInDarkField, false, None, 6);
}
#[test]
fn flicker_third_step_reveal_extends_a_hero_slow() {
    field_clock(Def::FlickerBSlow, false, Some(4), 5);
}
#[test]
fn flicker_creep_retires_at_the_original_boundary() {
    field_clock(Def::FlickerBSlow, true, None, 5);
}
#[test]
fn flicker_first_witness_cannot_cancel_itself() {
    field_clock(Def::FlickerBSlow, false, None, 1);
}
#[test]
fn flicker_creep_reapplication_after_extension_expires_is_fresh() {
    field_clock(Def::FlickerBSlow, true, Some(4), 7);
}

fn point(x: f32) -> Command {
    Command::Cast {
        slot: AbilitySlot::A,
        target: CastTarget::Point(Position { x, y: 0. }),
    }
}
fn third() -> Command {
    Command::Cast {
        slot: AbilitySlot::C,
        target: CastTarget::SelfCast,
    }
}
fn reveal_boot(item: BasicItem, n: usize) -> Duel {
    let (mut d, instance) = opponents_with_setup("Ardan", |w| {
        w.entities.set_gold(1, 5000);
        w.purchase(2, item).unwrap().granted.instance
    });
    hide(&mut d);
    d.seat.step(&[(
        2,
        Command::ActivateItem {
            instance,
            target: ItemTarget::SelfCast,
        },
    )]);
    walk(&mut d, n - 1);
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(1, Position { x: -18., y: 0. });
    d.seat.step(&[]);
    d
}
fn launch() -> Duel {
    let mut d = Duel::new(CasualAral, "Grumpjaw", 3.);
    hide(&mut d);
    let origin = Position { x: 6., y: 0. };
    let destination = Position { x: 2., y: 0. };
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(d.enemy, destination);
    publish(
        &mut d.seat,
        vec![
            CombatEvent::BuffApplied {
                projectile: None,
                buff: ActiveSimBuff {
                    source: 1,
                    target: 2,
                    kind: SimBuffKind::Stun,
                    instance: 19054,
                    remaining_seconds: 0.5,
                    stacks: 1,
                },
            }
            .into(),
            CombatEvent::ForcedMove {
                actor: 2,
                source: 1,
                kind: ForcedMoveKind::Knockback,
                origin,
                destination,
                speed: 16.,
                height: 0.,
                duration_seconds: 0.25,
                lock: None,
            }
            .into(),
        ],
    );
    d
}

#[tokio::test]
async fn grumpjaw_reveal_stun_and_knockback_all_start_at_launch() {
    let d = launch();
    let b = &d.seat.history.last().unwrap().1;
    let origins: Vec<_> = b
        .iter()
        .enumerate()
        .filter_map(|(i, m)| {
            if !m.is(Opcode::MoveToCorrection) {
                return None;
            }
            let p = PositionBody::read_body(&m.body).unwrap();
            (p.actor == ENEMY).then_some((i, p.x, p.y))
        })
        .collect();
    let stun = b
        .iter()
        .position(|m| application(m).is_some_and(|p| p.definition == 22))
        .unwrap();
    let movement = b.iter().position(|m| m.is(Opcode::AutoMoveTo)).unwrap();
    assert_eq!(
        assert_grant(&b[stun], Def::Stunned, OWNER, ENEMY, 0.5),
        19054
    );
    assert_eq!(origins.len(), 3);
    assert!(origins[0].0 < stun && stun < movement);
    assert_eq!(
        origins,
        [
            (origins[0].0, 6., 0.),
            (stun + 1, 6., 0.),
            (movement + 1, 6., 0.)
        ]
    );
    let flight = ForcedMove::read_body(&b[movement].body).unwrap();
    assert_eq!(
        (flight.actor, flight.mode, flight.speed, flight.destination),
        (ENEMY, ForcedMoveMode::Knockback, 16., [2., 0.0373975, 0.])
    );
}

#[tokio::test]
async fn grumpjaw_landing_is_not_another_launch() {
    let mut d = launch();
    let start = d.seat.history.len();
    walk(&mut d, 6);
    assert!(
        !records(&d.seat, start)
            .iter()
            .any(|m| m.is(Opcode::AutoMoveTo))
    );
    // The live handler records the last anchor and dash. It does not
    // integrate the flight. All three restored declarations must already
    // be settled at the destination, with no second dash to integrate.
    let [live, seek, observer, rejoined] = snapshots(&mut d).await;
    let a = &live.actors[&ENEMY];
    assert_eq!(a.position, [6., 0.0373975, 0.]);
    assert!(a.dashing && !a.settled);
    for model in [seek, observer, rejoined] {
        let a = &model.actors[&ENEMY];
        assert_eq!(a.position, [2., 0.0373975, 0.]);
        assert!(a.settled && !a.dashing);
    }
}

async fn boots(item: BasicItem, age: usize, end: usize, def: Def) {
    let mut d = reveal_boot(item, age);
    let activated = d.tick() - age as u64;
    let grants: Vec<_> = d
        .seat
        .history
        .iter()
        .flat_map(|(tick, b)| {
            b.iter().filter_map(move |m| {
                let g = application(m)?;
                (g.target == ENEMY && g.definition == def.as_raw()).then_some((*tick, m))
            })
        })
        .collect();
    let deadline = activated + end as u64;
    if age < end {
        assert_eq!(grants.len(), 1);
        assert_eq!(grants[0].0, d.tick());
        let handle = assert_grant(
            grants[0].1,
            def,
            ENEMY,
            ENEMY,
            (end - age) as f32 / TICK_HZ as f32,
        );
        assert_eq!(
            active(&d.seat.model, ENEMY, def).unwrap().prefix.instance,
            handle
        );
        for model in snapshots(&mut d).await {
            let g = active(&model, ENEMY, def).unwrap();
            assert_eq!((g.prefix.source, g.expires), (ENEMY, Some(deadline)));
        }
    } else {
        assert!(grants.is_empty());
        for model in snapshots(&mut d).await {
            assert!(active(&model, ENEMY, def).is_none());
        }
    }
}
#[tokio::test]
async fn journey_boots_appear_only_after_half_a_second_in_fog() {
    boots(BasicItem::JourneyBoots, 10, 40, Def::ItemJourneyBootsSprint).await;
}
#[tokio::test]
async fn journey_boots_hidden_through_expiry_stay_absent() {
    boots(BasicItem::JourneyBoots, 40, 40, Def::ItemJourneyBootsSprint).await;
}
#[tokio::test]
async fn war_treads_late_observer_sees_only_last_second() {
    boots(BasicItem::WarTreads, 40, 60, Def::ItemWarTreadsSpeed).await;
}

async fn capped_energy(queue: KnownQueue, cap: f32) {
    let mut d = if queue == SoloBots {
        interruptions::rise("Ringo")
    } else {
        Duel::new(queue, "Ringo", 2.)
    };
    {
        let mut r = d.seat.room.lock().unwrap();
        r.world.entities.set_max_energy(0, cap);
        r.world.entities.set_energy(0, 0.25);
    }
    d.seat.disconnect();
    d.seat.connect();
    let start = d.seat.history.len();
    walk(&mut d, 39);
    let deltas: Vec<_> = d.seat.history[start..]
        .iter()
        .flat_map(|(t, b)| {
            b.iter()
                .filter_map(ResourceChange::read)
                .filter(|r| r.actor == OWNER && r.resource() == ActorResource::Energy)
                .map(move |r| (*t, r.value.to_bits(), r.set_mode))
        })
        .collect();
    assert_eq!(deltas, [(36 * TICK_HZ, (cap - 0.25).to_bits(), 0)]);
    for model in snapshots(&mut d).await {
        assert_eq!(model.actors[&OWNER].energy.to_bits(), cap.to_bits());
    }
}
#[tokio::test]
async fn rise_half_point_cap_credits_only_one_quarter() {
    capped_energy(SoloBots, 0.5).await;
}
#[tokio::test]
async fn fold_single_point_pool_never_overpays_the_next_pulse() {
    capped_energy(SoloBotsFold, 1.).await;
}

fn paired(hero: &str) -> Duel {
    let mut d = Duel::new(SoloBotsFold, hero, 2.);
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(3, Position { x: 4., y: 0. });
    walk(&mut d, 1);
    d
}

fn contacts(d: &Duel, start: usize) -> Vec<(u64, u32, u32)> {
    d.seat.history[start..]
        .iter()
        .flat_map(|(t, b)| {
            b.iter()
                .filter_map(hit)
                .filter(|h| h.source == OWNER)
                .map(move |h| {
                    assert_eq!((h.word, h.byte, h.flag), (10, 1, 0));
                    (*t, h.target, h.operand.to_bits())
                })
        })
        .collect()
}
fn tendrils() -> Duel {
    let mut d = paired("Malene");
    d.order(third());
    walk(&mut d, 6);
    d.order(point(8.));
    walk(&mut d, 7);
    d
}
#[tokio::test]
async fn malene_shadow_tendrils_dispatch_three_distinct_rays() {
    let d = tendrils();
    let b = &d.seat.history.last().unwrap().1;
    let rays: Vec<_> = b
        .iter()
        .filter_map(|m| match m.fields().ok()? {
            Fields::Projectile(ProjectileAction::FireDirected(f)) => Some(f),
            _ => None,
        })
        .collect();
    assert_eq!(rays.len(), 3);
    for (ray, (handle, x, z)) in rays.iter().zip([
        (2200, 1., 0.),
        (2201, 0.97589743, -0.21822964),
        (2202, 0.97589743, 0.21822964),
    ]) {
        assert_eq!(
            (ray.projectile, ray.profile_word, ray.operand, ray.slots),
            (handle, 1043493024, 77, [17, 17])
        );
        assert_eq!(ray.values, [0., 0., 0., x, z, x, z, 20.]);
    }
    let payment: Vec<_> = b
        .iter()
        .filter_map(ResourceChange::read)
        .filter(|r| r.actor == OWNER && r.resource() == ActorResource::Energy)
        .map(|r| (r.set_mode, r.value))
        .collect();
    assert_eq!(payment, [(1, 260.)]);
}
#[tokio::test]
async fn malene_rejoin_between_overlapping_hits_does_not_repeat_the_center_ray() {
    let mut d = tendrils();
    let start = d.seat.history.len();
    walk(&mut d, 1);
    assert_eq!(contacts(&d, start), [(718, ENEMY, (-25_f32).to_bits()); 3]);
    d.seat.disconnect();
    d.seat.connect();
    let suffix = d.seat.history.len();
    walk(&mut d, 6);
    let amount = (-24_f32).to_bits();
    assert_eq!(
        contacts(&d, suffix),
        [
            (720, 1503, amount),
            (721, 1503, amount),
            (721, 1503, amount)
        ]
    );
    assert!(
        !records(&d.seat, suffix)
            .iter()
            .any(|m| m.is(Opcode::FireDirectedProjectile))
    );
}
#[tokio::test]
async fn malene_form_and_empowered_attack_outlive_the_volley() {
    let mut d = tendrils();
    walk(&mut d, 5);
    assert_eq!(d.tick(), 722);
    // The original six seconds end on tick 823. At tick 722 the
    // restored 101/20 s rounds up to binary16 5.05078125 (102 steps).
    for (model, (base, duration, end)) in snapshots(&mut d).await.into_iter().zip([
        (30000, 0x4600, 823),
        (30000, 0x450d, 824),
        (7001, 0x450d, 824),
        (30000, 0x450d, 824),
    ]) {
        for (def, instance, bits, expiry) in [
            (Def::MaleneDarkForm, base, 0xbc00, None),
            (Def::MaleneDarkEmpAttack, base + 1, duration, Some(end)),
        ] {
            let g = active(&model, OWNER, def).unwrap();
            assert_eq!(
                (
                    g.prefix.source,
                    g.prefix.target,
                    g.prefix.instance,
                    g.prefix.duration_bits,
                    g.expires
                ),
                (OWNER, OWNER, instance, bits, expiry)
            );
        }
    }
}

fn reload() -> Duel {
    let mut d = paired("Caine");
    d.order(Command::Attack(d.victim));
    walk(&mut d, 85);
    d
}
#[tokio::test]
async fn caine_sixth_round_changes_all_three_attack_selectors_before_speed() {
    let d = reload();
    let b = &d.seat.history.last().unwrap().1;
    let i = b
        .iter()
        .position(|m| application(m).is_some_and(|p| p.definition == 1208))
        .unwrap();
    assert_eq!(
        assert_grant(&b[i], Def::CaineOutOfAmmo, OWNER, OWNER, 2.),
        2107
    );
    for (j, key) in [8, 9, 10].into_iter().enumerate() {
        let m = &b[i + 1 + j];
        assert!(m.is(Opcode::OverrideAbility));
        let a = OverrideAbilityBody::read_body(&m.body).unwrap();
        assert_eq!((a.actor, a.key, a.replacement, a.flag), (OWNER, key, 3, 0));
    }
    assert_eq!(
        assert_grant(&b[i + 4], Def::CaineSpeedBoost, OWNER, OWNER, 2.),
        2108
    );
    assert_eq!(
        assert_grant(&b[i + 5], Def::CaineAmmoControl, OWNER, OWNER, 2.),
        2106
    );
}
#[tokio::test]
async fn caine_last_bullet_lands_once_during_dry_fire() {
    let mut d = reload();
    let start = d.seat.history.len();
    walk(&mut d, 39);
    let b = records(&d.seat, start);
    let shots: Vec<_> = b
        .iter()
        .filter_map(|m| hit(m))
        .filter(|h| h.source == OWNER)
        .map(|h| (h.target, h.operand, h.word, h.byte, h.flag))
        .collect();
    assert_eq!(shots, [(ENEMY, -63.076923, 5, 0, 0)]);
    let dry: Vec<_> = b
        .iter()
        .filter(|m| application(m).is_some_and(|g| g.definition == 1206))
        .map(|m| assert_grant(m, Def::CaineDryFire, OWNER, OWNER, 2.))
        .collect();
    assert_eq!(dry, [2109, 2110]);
}
#[tokio::test]
async fn caine_reload_restores_the_clip_before_clearing_overrides() {
    let mut d = reload();
    walk(&mut d, 40);
    let b = &d.seat.history.last().unwrap().1;
    let i = b
        .iter()
        .position(|m| application(m).is_some_and(|g| g.definition == 1203))
        .unwrap();
    assert_eq!(
        assert_grant(&b[i], Def::CaineAmmoPerk, OWNER, OWNER, -1.),
        2111
    );
    for (j, key) in [8, 9, 10].into_iter().enumerate() {
        let m = &b[i + 1 + j];
        assert!(m.is(Opcode::ClearAbilityOverride));
        let a = ClearAbilityOverrideBody::read_body(&m.body).unwrap();
        assert_eq!((a.actor, a.key), (OWNER, key));
    }
    for model in snapshots(&mut d).await {
        assert!(model.actors[&OWNER].ability_overrides.is_empty());
        assert_eq!(active(&model, OWNER, Def::CaineAmmoPerk).unwrap().stacks, 6);
    }
}

fn spire() -> Duel {
    let mut d = paired("Reim");
    d.order(point(3.));
    walk(&mut d, 9);
    d
}
#[tokio::test]
async fn winter_spire_chills_both_victims_before_the_marker_and_damage() {
    let d = spire();
    let b = &d.seat.history.last().unwrap().1;
    let grants: Vec<_> = b
        .iter()
        .filter_map(application)
        .filter(|g| matches!(g.definition, 653 | 656))
        .map(|g| {
            (
                g.target,
                g.source,
                g.instance,
                g.definition,
                g.duration_bits,
            )
        })
        .collect();
    assert_eq!(
        grants,
        [
            (ENEMY, OWNER, 4194822, 656, 0x3e00),
            (1503, OWNER, 4195334, 656, 0x3e00),
            (40000, OWNER, 30000, 653, 0xbc00)
        ]
    );
    assert_eq!(
        contacts(&d, d.seat.history.len() - 1),
        [
            (712, ENEMY, (-50_f32).to_bits()),
            (712, 1503, (-48_f32).to_bits())
        ]
    );
}
#[tokio::test]
async fn winter_spire_reconnect_one_step_before_shatter_preserves_both_contacts() {
    let mut d = spire();
    walk(&mut d, 19);
    d.seat.disconnect();
    d.seat.connect();
    let start = d.seat.history.len();
    walk(&mut d, 6);
    assert_eq!(
        contacts(&d, start),
        [
            (732, ENEMY, (-66.666664_f32).to_bits()),
            (732, 1503, (-64_f32).to_bits())
        ]
    );
    assert!(
        !records(&d.seat, start)
            .iter()
            .any(|m| application(m).is_some_and(|g| g.definition == 653))
    );
}

fn gust() -> Duel {
    let mut d = paired("Karas");
    d.order(point(8.));
    walk(&mut d, 6);
    d
}
#[tokio::test]
async fn fold_gust_keeps_one_projectile_for_two_hero_contacts() {
    let mut d = gust();
    let start = d.seat.history.len() - 1;
    walk(&mut d, 5);
    let b = records(&d.seat, start);
    let launches: Vec<_> = b
        .iter()
        .filter_map(|m| match m.fields().ok()? {
            Fields::Projectile(ProjectileAction::FireDirected(f)) => {
                Some((f.projectile, f.profile_word, f.operand, f.slots))
            }
            _ => None,
        })
        .collect();
    assert_eq!(launches, [(2200, 3011870743, 226, [17, 17])]);
    assert_eq!(
        contacts(&d, start),
        [
            (711, ENEMY, (-91.666664_f32).to_bits()),
            (711, 1503, (-88_f32).to_bits())
        ]
    );
}
#[tokio::test]
async fn fold_gust_rejoin_in_flight_binds_separate_slow_handles() {
    let mut d = gust();
    d.seat.disconnect();
    d.seat.connect();
    let start = d.seat.history.len();
    walk(&mut d, 2);
    let b = records(&d.seat, start);
    let grants: Vec<_> = b
        .iter()
        .filter_map(|m| application(m))
        .filter(|g| g.definition == Def::Slow.as_raw())
        .map(|g| (g.source, g.target, g.instance, g.duration_bits))
        .collect();
    assert_eq!(
        grants,
        [
            (OWNER, ENEMY, 4194822, 0x3e00),
            (OWNER, 1503, 4195334, 0x3e00)
        ]
    );
    assert!(!b.iter().any(|m| m.is(Opcode::FireDirectedProjectile)));
    for actor in [ENEMY, 1503] {
        assert_eq!(
            active(&d.seat.model, actor, Def::Slow).unwrap().expires,
            Some(741)
        );
    }
}

fn rally() -> Duel {
    let mut d = Duel::new(CasualAral, "Inara", 3.);
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(2, Position { x: 2., y: 0. });
    d.order(third());
    d
}
#[tokio::test]
async fn rally_pays_once_and_starts_dash_and_speed_on_distinct_clocks() {
    let mut d = rally();
    let b = &d.seat.history.last().unwrap().1;
    let cost: Vec<_> = b
        .iter()
        .filter_map(ResourceChange::read)
        .filter(|c| c.actor == OWNER && c.resource() == ActorResource::Energy)
        .map(|c| (c.value, c.set_mode))
        .collect();
    assert_eq!(cost, [(-100., 0)]);
    for model in snapshots(&mut d).await {
        for (def, end) in [
            (Def::InaraCSpeedBoostControl, 842),
            (Def::InaraCHasDashAvailable, 902),
        ] {
            let g = active(&model, OWNER, def).unwrap();
            assert_eq!((g.prefix.source, g.expires), (OWNER, Some(end)));
        }
    }
}
#[tokio::test]
async fn rally_pulses_visit_three_allies_in_descending_seat_order() {
    let mut d = rally();
    let start = d.seat.history.len();
    walk(&mut d, 10);
    let pulses: Vec<_> = d.seat.history[start..]
        .iter()
        .flat_map(|(tick, b)| {
            b.iter()
                .filter_map(application)
                .filter(|g| g.definition == 1164)
                .map(move |g| (*tick, g.target, g.source, g.instance, g.duration_bits))
        })
        .collect();
    let expected: Vec<_> = (0..9)
        .map(|i| {
            (
                704 + 4 * u64::from(i / 3),
                1504 - 2 * (i % 3),
                OWNER,
                30002 + i,
                0x4700,
            )
        })
        .collect();
    assert_eq!(pulses, expected);
}

fn guard() -> Duel {
    let mut d = Duel::new(SoloBotsFold, "Grace", 3.);
    {
        let mut r = d.seat.room.lock().unwrap();
        let e = &mut r.world.entities;
        let tower = e.iter().position(|a| wire_id(a.id) == 2011).unwrap();
        e.set_position(tower, Position { x: 14., y: 0. });
        e.set_position(2, Position { x: 9., y: 0. });
    }
    d.order(Command::Cast {
        slot: AbilitySlot::A,
        target: CastTarget::Entity(d.victim),
    });
    d
}
#[tokio::test]
async fn grace_shares_guard_with_a_shorter_allied_clock() {
    let d = guard();
    let b = &d.seat.history.last().unwrap().1;
    let guards: Vec<_> = b
        .iter()
        .filter_map(application)
        .filter(|g| g.definition == Def::GraceAGuardOmni.as_raw())
        .map(|g| (g.source, g.target, g.instance, g.duration_bits))
        .collect();
    assert_eq!(
        guards,
        [
            (OWNER, OWNER, 4194645, 0x4200),
            (OWNER, 1502, 4195157, 0x4000),
            (OWNER, OWNER, 4194582, 0x4200)
        ]
    );
}
#[tokio::test]
async fn grace_allied_guard_reduces_both_ramping_tower_shots() {
    let mut d = guard();
    let start = d.seat.history.len() - 1;
    walk(&mut d, 55);
    let shots: Vec<_> = d.seat.history[start..]
        .iter()
        .flat_map(|(t, b)| {
            b.iter()
                .filter_map(hit)
                .filter(|h| h.source == 2011)
                .map(move |h| (*t, h.target, h.operand, h.word, h.byte, h.flag))
        })
        .collect();
    assert_eq!(
        shots,
        [
            (718, 1502, -164.44446, 5, 3, 0),
            (738, 1502, -267.22223, 5, 3, 0)
        ]
    );
}

async fn simultaneous_damage(queue: KnownQueue) {
    let mut d = if queue == SoloBots {
        interruptions::rise("Ringo")
    } else {
        Duel::new(queue, "Ringo", 3.)
    };
    let victim = u32::from(wire_id(d.victim));
    let mut events = Vec::new();
    let mut expected = Vec::new();
    for (id, amount) in [(d.victim, 32.5), (d.source, 18.25), (d.victim, 4.75)] {
        events.extend(
            d.seat
                .room
                .lock()
                .unwrap()
                .world
                .apply_true_damage(id, amount),
        );
        expected.push((u32::from(wire_id(id)), -amount));
    }
    let before = [OWNER, victim].map(|id| d.seat.model.actors[&id].hp);
    publish(&mut d.seat, events);
    let b = &d.seat.history.last().unwrap().1;
    let hits: Vec<_> = b
        .iter()
        .filter_map(hit)
        .map(|h| (h.target, h.operand))
        .collect();
    assert_eq!(hits, expected);
    for model in snapshots(&mut d).await {
        assert_eq!(
            [OWNER, victim].map(|id| model.actors[&id].hp),
            [before[0] - 18.25, before[1] - 37.25]
        );
    }
}
#[tokio::test]
async fn blitz_split_damage_preserves_the_middle_hit_across_all_views() {
    simultaneous_damage(BlitzBotsSolo).await;
}
#[tokio::test]
async fn rise_actor_six_keeps_both_hits_across_all_views() {
    simultaneous_damage(SoloBots).await;
}
#[tokio::test]
async fn aral_mixed_team_hits_survive_late_observer_and_reconnect() {
    simultaneous_damage(CasualAral).await;
}

#[tokio::test]
async fn grace_allied_guard_expires_before_the_third_tower_hit() {
    let mut d = guard();
    {
        let mut r = d.seat.room.lock().unwrap();
        r.world.entities.set_max_hp(2, 4000.);
        r.world.entities.set_hp(2, 4000.);
    }
    let guard = active(&d.seat.model, 1502, Def::GraceAGuardOmni).unwrap();
    assert_eq!(
        (guard.prefix.instance, guard.prefix.source, guard.expires),
        (4195157, OWNER, Some(742))
    );
    walk(&mut d, 56);
    let hits: Vec<_> = d
        .seat
        .history
        .iter()
        .flat_map(|(t, b)| {
            b.iter()
                .filter_map(hit)
                .filter(|h| h.source == 2011)
                .map(move |h| (*t, h.target, h.operand, h.word, h.byte, h.flag))
        })
        .collect();
    assert_eq!(
        hits,
        [
            (718, 1502, -164.44446, 5, 3, 0),
            (738, 1502, -267.22223, 5, 3, 0),
            (758, 1502, -500., 5, 3, 0)
        ]
    );
    assert!(active(&d.seat.model, 1502, Def::GraceAGuardOmni).is_none());
}

//! Compare the loaded rank with the effect created by a real release.
//! Short positive measurements must survive fallback limits unchanged.
use super::*;
use crate::heroes::kits::SKYE;

fn preview(hero: &HeroKitSpec, key: &str, native: f32) {
    let w = measured_cast(hero, B, key, &[native; 5], 0.625);
    assert_eq!(w.kit_instant_self_radius(0, B), Some(0.625));
    assert!(w.entities.spells::<KitEffect>().any(|e| matches!(
        e.kind,
        KitEffectKind::DelayedBlast { radius: 0.625, .. }
            | KitEffectKind::GroundZone { radius: 0.625, .. }
    )));
}

#[test]
fn holy_nova_preview_agrees_with_stun_radius() {
    preview(&GRACE, "IMPACT_RADIUS", 3.5);
}
#[test]
fn chill_winds_preview_agrees_with_root_radius() {
    preview(&REIM, "Range", 4.5);
}
#[test]
fn overwhelm_preview_agrees_with_blast_radius() {
    preview(&YATES, "RADIUS", 3.5);
}

fn mine(key: &str, native: f32, value: f32) -> (u64, f32, f32) {
    let w = measured_cast(&YLVA, C, key, &[native; 3], value);
    w.entities
        .spells::<KitEffect>()
        .find_map(|e| match e.kind {
            KitEffectKind::TrapZone {
                end_tick,
                trigger_radius,
                blast_radius,
                ..
            } => Some((end_tick - w.tick, trigger_radius, blast_radius)),
            _ => None,
        })
        .unwrap()
}

#[test]
fn binding_mine_can_expire_before_arming() {
    assert_eq!(mine("TrapDuration", 60., 1.25), (25, 2.5, 6.));
}
#[test]
fn binding_mine_trigger_does_not_expand_to_the_default() {
    assert_eq!(mine("TrapTriggerRadius", 2.5, 0.5), (1200, 0.5, 6.));
}
#[test]
fn binding_mine_blast_is_independent_of_the_trigger() {
    assert_eq!(mine("ExplosionRadius", 6., 1.25), (1200, 2.5, 1.25));
}

fn stake(w: &World) -> (u64, f32, f32) {
    w.entities
        .spells::<KitEffect>()
        .find_map(|e| match e.kind {
            KitEffectKind::SegmentBarrier {
                end_tick, radius, ..
            } => Some((
                end_tick - w.tick,
                radius,
                e.position.dist(w.entities.position(0)),
            )),
            _ => None,
        })
        .unwrap()
}

#[test]
fn stake_can_use_a_short_link() {
    let w = measured_cast(&SILVERNAIL, A, "TRIPWIRE_ACTIVE_RANGE", &[8.; 5], 1.25);
    assert_eq!(stake(&w), (90, 1.25, 8.));
}
#[test]
fn short_tripwire_keeps_the_authored_expiry() {
    let w = measured_cast(
        &SILVERNAIL,
        A,
        "TRIPWIRE_DURATION",
        &[4., 4.5, 5., 5.5, 7.],
        0.75,
    );
    assert_eq!(stake(&w), (15, 8., 8.));
}
#[test]
fn stake_placement_uses_the_same_reach_as_link_selection() {
    for reach in [3., 14.] {
        let (w, ..) = release_at(
            &SILVERNAIL,
            A,
            &[("RANGE", 8.5, reach)],
            Some(Position::default()),
        );
        assert_eq!(stake(&w), (90, 8., reach));
    }
}
#[test]
fn rebuke_preserves_the_loaded_push_distance() {
    let w = measured_cast(&SILVERNAIL, C, "MINIMUM_KNOCKBACK", &[2.2; 3], 1.75);
    assert!(w.entities.spells::<KitEffect>().any(|e| matches!(
        e.kind,
        KitEffectKind::Projectile {
            impact: ProjectileImpact::SilvernailBolt { distance: 1.75, .. },
            ..
        }
    )));
}

fn channel(hero: &HeroKitSpec, slot: AbilitySlot, key: &str, native: &[f32]) {
    let w = measured_cast(hero, slot, key, native, 0.15);
    assert!(w.entities.spells::<KitEffect>().any(|e| matches!(
        e.kind, KitEffectKind::ChannelBeam { end_tick, .. } if end_tick == w.tick + 3
    )));
}
#[test]
fn big_red_button_respects_a_three_tick_channel() {
    channel(&JOULE, C, "CHANNEL_TIME", &[1.5; 3]);
}
#[test]
fn suppressing_fire_respects_a_three_tick_channel() {
    channel(&SAW, B, "Channel_Duration", &[2.; 5]);
}
#[test]
fn dragon_breath_respects_a_three_tick_channel() {
    channel(&SKAARF, C, "CHANNEL_DUR", &[3.; 3]);
}
#[test]
fn binding_light_can_expire_before_the_next_pulse() {
    let w = measured_cast(&FLICKER, A, "FIELD_DURATION", &[2.; 5], 0.1);
    assert!(w.entities.spells::<KitEffect>().any(|e| matches!(
        e.kind, KitEffectKind::GroundZone { end_tick, .. } if end_tick == w.tick + 2
    )));
}

#[test]
fn red_mist_uses_the_same_damage_radius_outside_aral() {
    let (w, ..) = release(&RONA, C, &[("DamageRadius", 1.9, 1.25)]);
    assert!(
        w.entities
            .spells::<KitEffect>()
            .any(|e| matches!(e.kind, KitEffectKind::GroundZone { radius: 1.25, .. }))
    );
}
#[test]
fn red_mist_prepays_the_full_two_second_interval() {
    let (mut w, ..) = release(&RONA, C, &[("TickPerSecond", 2., 0.5)]);
    let mut events = vec![];
    let ctx = HeroKitContext::new(&mut w, &mut events, 0);
    assert_eq!(
        crate::heroes::kits::red_mist::active_interval(&ctx),
        (40, 50.)
    );
}
#[test]
fn slower_cloud_delays_its_first_pulse() {
    let (w, ..) = release(&HERO057, C, &[("Ticks_Per_Second", 2., 0.5)]);
    assert!(w.entities.spells::<KitEffect>().any(|e| matches!(
        e.kind, KitEffectKind::GroundZone { ticks_interval: 40, next_tick, .. }
            if next_tick == w.tick + 40
    )));
}
#[test]
fn forward_barrage_uses_one_rate_for_the_damage_and_clock() {
    let (mut w, ..) = matchup(&SKYE, A, &[("ShotsPerSecond", 10., 0.5)]);
    w.entities[0].item_stats.crystal = 0.;
    w.entities[0].item_stats.bonus_weapon = 0.;
    w.kit_execute_release(0, A, 2, CastTarget::Point(EAST), &mut vec![])
        .unwrap();
    let kit = w.entities.hero_kit(0).unwrap();
    assert_eq!(kit.timers[1], w.tick + 40);
    assert_eq!(kit.counters[1], 40);
    assert_eq!(
        crate::heroes::kits::skye_barrage_damage(&HeroKitContext::new(&mut w, &mut vec![], 0), 2),
        360.
    );
}
#[test]
fn gift_of_fire_waits_two_seconds_to_pay_two_seconds_of_healing() {
    let (mut w, ally, _) = matchup(&ADAGIO, A, &[("TicksPerSecond", 2., 0.5)]);
    let i = w.index(ally).unwrap();
    w.entities.set_hp(i, 100.);
    w.entities[0].item_stats.crystal = 0.;
    let mut events = vec![];
    ADAGIO.a.custom_exec.unwrap()(
        &mut HeroKitContext::new(&mut w, &mut events, 0),
        A,
        2,
        CastTarget::Entity(ally),
    )
    .unwrap();
    let hp = w.entities.hp(i);
    for t in 1..=40 {
        w.tick += 1;
        w.advance_spell_family::<KitEffect>(&mut events);
        assert_eq!(w.entities.hp(i), if t == 40 { hp + 40. } else { hp });
    }
}
#[test]
fn shroudstep_blink_defers_chakram_until_the_loaded_deadline() {
    let (mut w, ..) = release_at(&IDRIS, A, &[("Pre Blink Delay", 0.1, 0.25)], Some(EAST));
    for tick in 1..=5 {
        w.tick += 1;
        crate::heroes::native::chakram::advance(&mut w, 0);
        assert_eq!(w.idris_post_ability(0).is_some(), tick == 5);
    }
}

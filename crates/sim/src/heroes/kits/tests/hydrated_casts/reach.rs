//! Change just rank two. Exercise start-time validation on both sides
//! of the loaded limit, then check the actual release for directional kits.
use super::*;
use crate::heroes::kits::{ARDAN, BAPTISTE, CELESTE, LYRA, WARHAWK};

const SHORT: f32 = 0.75;

fn admission(hero: &HeroKitSpec, slot: AbilitySlot, key: &str, native: &[f32]) {
    let (mut w, ally, enemy) = matchup(hero, slot, &[]);
    let actor = w.entities[0].id;
    assert_eq!(w.effective_cast_range(actor, slot), Some(native[1]));
    change_curve(&mut w, hero, slot, key, native, SHORT);
    assert_eq!(w.effective_cast_range(actor, slot), Some(SHORT));
    let targeting = match slot {
        A => hero.a.targeting,
        B => hero.b.targeting,
        C => hero.c.targeting,
    };
    // A center-targeted cast has 0.75 units of recipient allowance.
    for distance in [1.5, 1.75] {
        let origin = w.entities.position(0);
        let point = Position {
            x: origin.x + distance,
            ..origin
        };
        let target = match targeting {
            CastTargeting::TargetEnemy | CastTargeting::TargetAllyOrSelf => {
                let id = if targeting == CastTargeting::TargetEnemy {
                    enemy
                } else {
                    ally
                };
                let index = w.entities.gameplay_index(id).unwrap();
                w.entities.set_position(index, point);
                CastTarget::Entity(id)
            }
            CastTargeting::GroundPoint | CastTargeting::TargetLocationOrEntity => {
                CastTarget::Point(point)
            }
            _ => panic!("unexpected targeting {targeting:?}"),
        };
        let result = w.kit_castable(0, slot, target).map(|_| ());
        assert_eq!(
            result,
            if distance == 1.5 {
                Ok(())
            } else {
                Err("cast out of range")
            }
        );
    }
    w.entities.set_ability_ranks(0, [1; 3]);
    assert_eq!(w.effective_cast_range(actor, slot), Some(native[0]));
}

fn flight(hero: &HeroKitSpec, slot: AbilitySlot, key: &str, native: &[f32]) {
    let w = measured_cast(hero, slot, key, native, SHORT);
    let trajectories: Vec<_> = w
        .entities
        .spells::<KitEffect>()
        .filter(|effect| {
            matches!(
                effect.kind,
                KitEffectKind::Projectile { .. } | KitEffectKind::DashMotion { .. }
            )
        })
        .map(|effect| effect.position.dist(effect.goal))
        .collect();
    assert_eq!(trajectories, [SHORT]);
}

fn wave(hero: &HeroKitSpec, slot: AbilitySlot, key: &str, native: &[f32]) {
    for distance in [SHORT, 1.] {
        let (mut w, _, enemy) = matchup(hero, slot, &[]);
        change_curve(&mut w, hero, slot, key, native, SHORT);
        let i = w.entities.gameplay_index(enemy).unwrap();
        let origin = w.entities.position(0);
        w.entities.set_position(
            i,
            Position {
                x: origin.x + distance,
                ..origin
            },
        );
        let before = w.entities.hp(i);
        w.kit_execute_release(0, slot, 2, CastTarget::Point(EAST), &mut vec![])
            .unwrap();
        assert_eq!(w.entities.hp(i) < before, distance <= SHORT);
    }
}

#[test]
fn baron_b_admission() {
    admission(&BARON, B, "Range", &[10.0; 5]);
}

#[test]
fn baron_c_admission() {
    admission(&BARON, C, "Range", &[200.0; 3]);
}

#[test]
fn koshka_a_admission() {
    admission(&KOSHKA, A, "Range", &[8.0; 5]);
}

#[test]
fn koshka_c_admission() {
    admission(&KOSHKA, C, "Range", &[6.0; 3]);
}

#[test]
fn ringo_a_admission() {
    admission(&RINGO, A, "Range", &[8.0; 5]);
}

#[test]
fn ringo_c_admission() {
    admission(&RINGO, C, "Range", &[13.0; 3]);
}

#[test]
fn silvernail_a_admission() {
    admission(&SILVERNAIL, A, "RANGE", &[8.5; 5]);
}

#[test]
fn silvernail_b_admission() {
    admission(&SILVERNAIL, B, "RANGE", &[9.0, 9.0, 9.0, 9.0, 11.0]);
}

#[test]
fn adagio_a_admission() {
    admission(&ADAGIO, A, "Range", &[7.5; 5]);
}

#[test]
fn adagio_b_admission() {
    admission(&ADAGIO, B, "Range", &[7.5; 5]);
}

#[test]
fn ardan_a_admission() {
    admission(&ARDAN, A, "Range", &[7.0, 7.0, 7.0, 7.0, 9.0]);
}

#[test]
fn ardan_c_admission() {
    admission(&ARDAN, C, "Range", &[8.0; 3]);
}

#[test]
fn flicker_a_admission() {
    admission(&FLICKER, A, "Range", &[8.0; 5]);
}

#[test]
fn fortress_a_admission() {
    admission(&FORTRESS, A, "RANGE", &[7.0, 7.0, 7.0, 7.0, 9.0]);
}

#[test]
fn grace_a_admission() {
    admission(&GRACE, A, "Range", &[7.0, 7.0, 7.0, 7.0, 9.0]);
}

#[test]
fn lorelai_a_admission() {
    admission(&LORELAI, A, "RANGE", &[8.0, 8.0, 8.0, 8.0, 9.5]);
}

#[test]
fn lyra_a_admission() {
    admission(&LYRA, A, "Range", &[10.0, 10.0, 10.0, 10.0, 12.0]);
}

#[test]
fn lyra_c_admission() {
    admission(&LYRA, C, "Range", &[10.0, 20.0, 30.0]);
}

#[test]
fn yates_c_admission() {
    admission(&YATES, C, "RANGE", &[180.0; 3]);
}

#[test]
fn celeste_a_admission() {
    admission(&CELESTE, A, "Range", &[7.0, 7.0, 7.0, 7.0, 9.0]);
}

#[test]
fn samuel_b_admission() {
    admission(&SAMUEL, B, "Range", &[14.0, 18.0, 22.0, 26.0, 30.0]);
}

#[test]
fn warhawk_b_admission() {
    admission(&WARHAWK, B, "RANGE", &[9.0; 5]);
}

#[test]
fn warhawk_c_admission() {
    admission(&WARHAWK, C, "RANGE", &[18.0; 3]);
}

#[test]
fn baptiste_b_admission() {
    admission(&BAPTISTE, B, "Range", &[6.0; 5]);
}

#[test]
fn glaive_b_admission() {
    admission(&GLAIVE, B, "Range", &[3.0; 5]);
}

#[test]
fn grumpjaw_c_admission() {
    admission(&GRUMPJAW, C, "Range", &[4.0; 3]);
}

#[test]
fn reim_a_admission() {
    admission(&REIM, A, "Range", &[6.0, 6.0, 6.0, 6.0, 8.0]);
}

#[test]
fn shin_b_admission() {
    admission(&SHIN, B, "Range", &[6.0; 5]);
}

#[test]
fn shin_c_admission() {
    admission(&SHIN, C, "RANGE", &[7.0; 3]);
}

#[test]
fn tony_b_admission() {
    admission(&TONY, B, "RANGE", &[8.0; 5]);
}

#[test]
fn anka_c_flight() {
    flight(&ANKA, C, "Range", &[6.0; 3]);
}

#[test]
fn baptiste_a_flight() {
    flight(&BAPTISTE, A, "Range", &[7.0, 7.0, 7.0, 7.0, 8.0]);
}

#[test]
fn joule_b_flight() {
    flight(&JOULE, B, "RANGE", &[7.0; 5]);
}

#[test]
fn reza_a_flight() {
    flight(&REZA, A, "RANGE", &[7.5, 7.5, 7.5, 7.5, 9.5]);
}

#[test]
fn gwen_a_wave() {
    wave(&GWEN, A, "Range", &[10.0; 5]);
}

#[test]
fn sanfeng_c_wave() {
    wave(&SANFENG, C, "DAMAGE_RADIUS", &[6.5; 3]);
}

#[test]
fn kestrel_c_uses_the_loaded_contact_radius_below_the_default() {
    let w = measured_cast(&KESTREL, C, "ShotRadius", &[1.; 3], 0.25);
    assert!(
        w.entities.spells::<KitEffect>().any(|effect| {
            matches!(effect.kind, KitEffectKind::Projectile { radius: 0.25, .. })
        })
    );
}

#[test]
fn afterburn_uses_the_loaded_distance_even_for_a_short_dash() {
    let (mut w, ..) = matchup(&GLAIVE, A, &[("Range", 8., SHORT), ("DashSpeed", 30., 5.)]);
    w.kit_execute_release(0, A, 2, CastTarget::Point(EAST), &mut vec![])
        .unwrap();
    assert!(w.entities.spells::<KitEffect>().any(|effect| {
        matches!(effect.kind, KitEffectKind::DashMotion { .. })
            && effect.position.dist(effect.goal) == SHORT
    }));
}

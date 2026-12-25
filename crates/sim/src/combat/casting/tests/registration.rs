//! Exercise the same dispatch that game and AI commands use. A selector
//! can exist in the client catalog and still lack a runnable effect.
use super::*;
use crate::heroes::engine::{
    AbilityKitSpec, CastTargeting, HeroKitSpec, MusicalNote, ResourceKind,
};
use crate::heroes::kits::all_specs;

#[derive(Debug, PartialEq, Eq)]
enum InvalidRule {
    NoEffect,
    UnsupportedDebit,
    UnpaidStart,
    UntrackedTarget,
    MissingControllerAction,
}

fn check_rule(
    kit: &HeroKitSpec,
    slot: AbilitySlot,
    ab: &AbilityKitSpec,
    policy: CastPolicy,
) -> Result<(), InvalidRule> {
    if !ab.executable() {
        return Err(InvalidRule::NoEffect);
    }
    if policy.debit == DebitAt::Start
        && !matches!(kit.resource, ResourceKind::Energy | ResourceKind::Stamina)
    {
        return Err(InvalidRule::UnsupportedDebit);
    }
    if (policy.cooldown == CooldownAt::Start || policy.start_cue != StartCue::Standard)
        && policy.debit != DebitAt::Start
    {
        return Err(InvalidRule::UnpaidStart);
    }
    if policy.lock == TargetLock::TrackActor && ab.targeting != CastTargeting::TargetEnemy {
        return Err(InvalidRule::UntrackedTarget);
    }
    let controller = matches!(
        policy.cooldown,
        CooldownAt::ChargeEnd | CooldownAt::RecastEnd | CooldownAt::ControllerEnd
    ) || matches!(
        policy.native_cancel,
        NativeCancel::Recast
            | NativeCancel::Charge
            | NativeCancel::Barrage
            | NativeCancel::Whirlwind
    );
    if controller
        && !kit
            .variants
            .iter()
            .any(|v| v.slot == HeroSlot::alternate(slot) && v.spec.executable())
    {
        return Err(InvalidRule::MissingControllerAction);
    }
    Ok(())
}

#[test]
fn cast_registration_checks_policy_ownership_and_all_runtime_variants() {
    let mut w = aral("Viola");
    let mut blitz = roster("Viola");
    blitz.use_blitz().unwrap();
    for spec in all_specs() {
        w.entities[0].type_id = spec.type_id;
        w.entities.clear_hero_kit(0);
        for slot in [A, B, C] {
            let base = spec.variant(HeroSlot::primary(slot)).unwrap();
            let active = w
                .active_ability_spec(0, slot)
                .unwrap_or_else(|| panic!("{} {slot:?} lacks a release", spec.hero_id));
            assert!(std::ptr::eq(active, base));
            for mode in [&w, &blitz] {
                assert_eq!(
                    check_rule(spec, slot, active, mode.cast_policy(spec.type_id, slot)),
                    Ok(()),
                    "{} {slot:?}",
                    spec.hero_id
                );
            }
        }
        for v in spec.variants {
            w.entities.clear_hero_kit(0);
            let slot = v.slot.base_slot();
            let deadline = w.tick + 1;
            let k = w.entities.hero_kit_or_insert(0);
            if spec.type_id == Hero::Viola.as_raw() {
                let discord = match v.slot {
                    HeroSlot::C2 => 1,
                    HeroSlot::C3 => 2,
                    HeroSlot::C4 => 3,
                    _ => panic!("unknown chord {:?}", v.slot),
                };
                k.musical_notes = std::array::from_fn(|i| {
                    Some(if i < discord {
                        MusicalNote::Discord
                    } else {
                        MusicalNote::Harmony
                    })
                });
                k.musical_note_count = 3;
            } else if spec.type_id == Hero::Malene.as_raw() {
                k.form = 1;
            } else {
                k.recast_until[slot.idx()] = deadline;
                k.step_stage[slot.idx()] = 1;
            }
            assert!(
                w.active_ability_spec(0, slot)
                    .is_some_and(|active| std::ptr::eq(active, &v.spec)),
                "{} {:?} is unreachable",
                spec.hero_id,
                v.slot
            );
            assert!(v.spec.executable());
        }
    }
}

#[test]
fn cast_registration_catches_empty_actions_missing_controllers_and_bad_policies() {
    let w = aral("Idris");
    let spec = crate::heroes::kits::kit_spec(Hero::Idris.as_raw()).unwrap();
    let mut policy = w.cast_policy(spec.type_id, C);
    let mut bad = *spec;
    bad.variants = &[];
    assert_eq!(
        check_rule(&bad, C, &spec.c, policy),
        Err(InvalidRule::MissingControllerAction)
    );
    let blank = AbilityKitSpec {
        ability_id: spec.c.ability_id,
        ..AbilityKitSpec::DEFAULT
    };
    assert_eq!(
        check_rule(spec, C, &blank, policy),
        Err(InvalidRule::NoEffect)
    );
    policy.lock = TargetLock::TrackActor;
    assert_eq!(
        check_rule(spec, C, &spec.c, policy),
        Err(InvalidRule::UntrackedTarget)
    );
    policy.debit = DebitAt::Start;
    let unsupported = HeroKitSpec {
        resource: ResourceKind::Focus,
        ..*spec
    };
    assert_eq!(
        check_rule(&unsupported, C, &spec.c, policy),
        Err(InvalidRule::UnsupportedDebit)
    );
    policy.debit = DebitAt::Release;
    policy.cooldown = CooldownAt::Start;
    assert_eq!(
        check_rule(spec, C, &spec.c, policy),
        Err(InvalidRule::UnpaidStart)
    );
}

#[test]
fn cast_registration_does_not_borrow_a_different_buttons_recast() {
    let mut w = aral("Idris");
    let deadline = w.tick + 10;
    let k = w.entities.hero_kit_or_insert(0);
    k.recast_until[A.idx()] = deadline;
    k.step_stage[A.idx()] = 2;
    assert!(w.active_ability_spec(0, A).is_none());
    let target = Point(Position { x: 3., y: 4. });
    let digest = w.state_digest();
    assert_eq!(w.preview_cast(1, A, target), Err("ability unavailable"));
    assert_eq!(
        w.command(1, Command::Cast { slot: A, target }),
        Err("ability unavailable")
    );
    assert_eq!(digest, w.state_digest());
}

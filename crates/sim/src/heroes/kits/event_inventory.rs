//! Cross-check client definitions, the selector array and runtime variants.
//! A named effect in the definition export need not be a player action.
use super::kit_spec;
use crate::heroes::engine::{AbilityKitSpec, CastTargeting, HeroSlot, ResourceKind};
use halcyon_data::{
    AbilityEntryKind, AbilitySetEntry, GameData, HeroAbilityProfile, all_hero_ability_slots,
    hero_ability_profile,
};
use serde::Serialize;
use std::collections::BTreeSet;

#[derive(Serialize)]
struct Inventory<'a> {
    profile: &'static HeroAbilityProfile,
    resource: ResourceKind,
    perk: &'static str,
    hooks: Vec<Hook>,
    selectors: &'static [AbilitySetEntry],
    definitions: Vec<&'a str>,
    actions: Vec<Action>,
}

#[derive(Serialize)]
enum Hook {
    Tick,
    BasicAttack,
    AbilityCast,
    AbilityDamage,
    TakeDamage,
    KillAssist,
    CrystalAttacks,
    AttackMultiplier(f32),
    AttackSpeedEfficiency(f32),
    Cleave { radius: f32, fraction: f32 },
    DowngradeCrowdControl,
    HealingReceived { base: f32, per_level: f32 },
}

#[derive(Serialize)]
struct Action {
    slot: HeroSlot,
    ability_id: &'static str,
    targeting: CastTargeting,
    target_check: bool,
    on_start: bool,
    custom: bool,
    effects: usize,
}

impl Action {
    fn new(slot: HeroSlot, spec: AbilityKitSpec) -> Self {
        Self {
            slot,
            ability_id: spec.ability_id,
            targeting: spec.targeting,
            target_check: spec.check_target.is_some(),
            on_start: spec.on_start.is_some(),
            custom: spec.custom_exec.is_some(),
            effects: spec.effects.len(),
        }
    }
}

#[test]
fn hero_special_event_inventory() {
    let data = GameData::builtin();
    let mut rows = Vec::new();
    for layout in all_hero_ability_slots() {
        let id = layout.template.as_raw();
        let kit = kit_spec(id).unwrap();
        let profile = hero_ability_profile(id).unwrap();
        let definitions = data.hero_abilities_for(layout.template).unwrap();
        assert_eq!(kit.hero_id, layout.hero_id);
        assert_eq!(profile.hero_id, layout.hero_id);
        assert_eq!(definitions.hero_id, layout.hero_id);
        let mut actions = vec![
            Action::new(HeroSlot::A, kit.a),
            Action::new(HeroSlot::B, kit.b),
            Action::new(HeroSlot::C, kit.c),
        ];
        actions.extend(kit.variants.iter().map(|v| Action::new(v.slot, v.spec)));
        let mut seen = BTreeSet::new();
        for action in &actions {
            assert!(
                kit.variant(action.slot)
                    .is_some_and(AbilityKitSpec::executable),
                "{} {:?} lacks a registered executable action",
                kit.hero_id,
                action.slot
            );
            assert!(
                seen.insert(action.slot),
                "{} duplicate {:?}",
                kit.hero_id,
                action.slot
            );
            if let Some(entry) = layout
                .entries
                .iter()
                .find(|e| e.ability_id == action.ability_id)
            {
                let slot = match entry.kind {
                    AbilityEntryKind::Primary(s)
                    | AbilityEntryKind::DualForm(s)
                    | AbilityEntryKind::SubAbility(s) => s,
                    AbilityEntryKind::Auxiliary => {
                        panic!("unexpected auxiliary action {}", entry.ability_id)
                    }
                };
                assert_eq!(
                    slot.ordinal(),
                    action.slot.base_slot().idx(),
                    "{}",
                    entry.ability_id
                );
            }
        }
        for entry in layout.entries {
            if matches!(
                entry.kind,
                AbilityEntryKind::Primary(_) | AbilityEntryKind::DualForm(_)
            ) {
                assert!(
                    actions.iter().any(|a| a.ability_id == entry.ability_id),
                    "{} missing action {}",
                    kit.hero_id,
                    entry.ability_id
                );
            }
        }

        let p = &kit.perk;
        let hooks = [
            p.on_tick.map(|_| Hook::Tick),
            p.on_basic_attack.map(|_| Hook::BasicAttack),
            p.on_ability_cast.map(|_| Hook::AbilityCast),
            p.on_ability_damage.map(|_| Hook::AbilityDamage),
            p.on_take_damage.map(|_| Hook::TakeDamage),
            p.on_kill_assist.map(|_| Hook::KillAssist),
            p.basic_attack_is_crystal.then_some(Hook::CrystalAttacks),
            (p.basic_attack_damage_mult != 1.)
                .then_some(Hook::AttackMultiplier(p.basic_attack_damage_mult)),
            (p.attack_speed_efficiency != 1.)
                .then_some(Hook::AttackSpeedEfficiency(p.attack_speed_efficiency)),
            (p.basic_cleave_radius > 0.).then_some(Hook::Cleave {
                radius: p.basic_cleave_radius,
                fraction: p.basic_cleave_fraction,
            }),
            p.unstoppable_cc_downgrade
                .then_some(Hook::DowngradeCrowdControl),
            (p.healing_received_mult_base != 1. || p.healing_received_mult_per_level != 0.)
                .then_some(Hook::HealingReceived {
                    base: p.healing_received_mult_base,
                    per_level: p.healing_received_mult_per_level,
                }),
        ]
        .into_iter()
        .flatten()
        .collect();
        rows.push(Inventory {
            profile,
            resource: kit.resource,
            perk: p.id,
            hooks,
            selectors: layout.entries,
            definitions: definitions
                .abilities
                .iter()
                .map(|a| a.ability_id.as_str())
                .collect(),
            actions,
        });
    }
    assert_eq!(rows.len(), 61);
    assert_eq!(rows.iter().filter(|r| r.profile.is_playable).count(), 57);
    if let Some(path) = std::env::var_os("HALCYON_QA_HERO_INVENTORY") {
        serde_json::to_writer_pretty(std::fs::File::create_new(path).unwrap(), &rows).unwrap();
    }
}

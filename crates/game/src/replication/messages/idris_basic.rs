//! c65272bb: 38 melee weapon impacts from Idris, each followed by A then C.
//! Both paths were locked. These zero adjustments preserve any running timer.
use super::wire_id;
use halcyon_data::{EntityTemplate, fnv1a_32_const};
use halcyon_protocol::{CooldownMode, Message, ModifyCooldownBody};
use halcyon_sim::{
    CombatEvent, DamageOrigin, DamagePresentation, DamageSchool, Event, ImpactEffect, Kind, World,
};

const SHROUDSTEP: u32 = fnv1a_32_const("Ability__Idris__A");
const SHIMMER_STRIKE: u32 = fnv1a_32_const("Ability__Idris__C");

pub(super) fn append_cooldowns(
    out: &mut Vec<Message>,
    world: &World,
    event: &Event,
    visible: &impl Fn(u32) -> bool,
) {
    let Event::Combat(CombatEvent::Damage {
        source,
        target,
        amount,
        projectile: None,
        effect: ImpactEffect::Standard,
        presentation:
            Some(DamagePresentation {
                origin: DamageOrigin::BasicAttack,
                school: DamageSchool::Weapon,
                source_kind: Some(Kind::Hero),
                basic_projectile_release_tick: None,
                ..
            }),
        ..
    }) = *event
    else {
        return;
    };
    if !world.is_5v5_enabled()
        || source == target
        || amount <= 0.
        || !visible(source)
        || !world
            .entities
            .gameplay_index(source)
            .is_some_and(|i| world.entities[i].type_id == EntityTemplate::Idris.as_raw())
        || world.idris_unlocked_paths(source) != (false, false)
    {
        return;
    }
    for key in [SHROUDSTEP, SHIMMER_STRIKE] {
        out.push(
            ModifyCooldownBody::from_mode(
                u32::from(wire_id(source)),
                key,
                0.,
                CooldownMode::Adjust,
            )
            .encode_padded(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::super::{append_combat, append_combat_with_source};
    use super::*;
    use halcyon_protocol::Opcode;

    #[test]
    fn rise_idris_adjustments_require_a_visible_melee_basic_impact_with_both_paths_locked() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 10, data).unwrap();
        world.select_hero(0, "Idris", data).unwrap();
        let hit = |origin, amount| {
            Event::Combat(CombatEvent::Damage {
                source: 1,
                target: 2,
                projectile: None,
                effect: ImpactEffect::Standard,
                presentation: Some(DamagePresentation {
                    origin,
                    school: DamageSchool::Weapon,
                    source_kind: Some(Kind::Hero),
                    critical: false,
                    basic_projectile_release_tick: None,
                    unclamped_hp_damage: amount,
                    absorbed: 0.,
                    shield_before: Default::default(),
                    shield_after: Default::default(),
                }),
                amount,
                hp: 120.,
            })
        };
        let basic = hit(DamageOrigin::BasicAttack, 20.);
        let mut out = Vec::new();
        append_combat(&mut out, &world, &basic, |_| true);
        assert_eq!(out.len(), 1);
        world.use_sovereigns_rise_5v5(Some(data)).unwrap();
        world.entities.set_ability_ranks(0, [1, 0, 0]);
        out.clear();
        append_combat(&mut out, &world, &basic, |_| true);
        assert_eq!(out.len(), 3);
        assert!(out[0].is(Opcode::HealthImpact));
        // 35.757 s, remapped 1522 -> 1500. Byte 12 is Adjust, never Set.
        assert_eq!(
            out[1..],
            [
                Message::known(
                    Opcode::ModifyCooldown,
                    [0, 0, 5, 220, 0x5f, 0xb5, 0xeb, 0xfd, 0, 0, 0, 0, 0, 0]
                ),
                Message::known(
                    Opcode::ModifyCooldown,
                    [0, 0, 5, 220, 0x5d, 0xb5, 0xe8, 0xd7, 0, 0, 0, 0, 0, 0]
                ),
            ]
        );
        out.clear();
        append_combat(&mut out, &world, &basic, |id| id != 2);
        assert!(out.is_empty());
        append_combat_with_source(&mut out, &world, &basic, |id| id == 2, Some(&|_| true));
        assert_eq!(out.len(), 1);
        for other in [
            hit(DamageOrigin::Ability, 20.),
            hit(DamageOrigin::ItemProc, 20.),
            hit(DamageOrigin::BasicAttack, 0.),
        ] {
            out.clear();
            append_combat(&mut out, &world, &other, |_| true);
            assert!(out.iter().all(|m| !m.is(Opcode::ModifyCooldown)));
        }
        world.entities[0].item_stats.crystal = 100.;
        out.clear();
        append_combat(&mut out, &world, &basic, |_| true);
        assert_eq!(out.len(), 1);
        world.entities[0].item_stats.crystal = 0.;
        world.entities.set_gold(0, 10_000);
        world
            .purchase(1, halcyon_sim::BasicItem::Sorrowblade)
            .unwrap();
        assert_eq!(world.idris_unlocked_paths(1), (true, false));
        out.clear();
        append_combat(&mut out, &world, &basic, |_| true);
        assert_eq!(out.len(), 1);
    }
}

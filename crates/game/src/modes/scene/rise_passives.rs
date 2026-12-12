//! Persistent self effects in the 14 Solo c65272bb checkpoints. The same actor
//! keeps the same instance across death and reconnect. Baron's transient
//! launcher effects use the same definition as the permanent controller.

use crate::replication::messages::wire_id;
use halcyon_data::EntityTemplate as Hero;
use halcyon_protocol::{BuffApplication, BuffDefinition as Buff, BuffExtras, BuffPrefix, Message};
use halcyon_sim::{ActorView, World};

const PASSIVES: &[(Hero, &[Buff])] = &[
    (Hero::Amael, &[Buff::AmaelEmpowerMeter]),
    (Hero::Ardan, &[Buff::ArdanPerkStimArmor]),
    (
        Hero::Baron,
        &[
            Buff::BaronPerkRangeBonusControl,
            Buff::BaronPerkAAlternateTubes,
            Buff::BaronPlaySpawnOrRespawnAnimation,
        ],
    ),
    (
        Hero::Skye,
        &[
            Buff::SkyePerkLockOnControl,
            Buff::SkyePlaySpawnOrRespawnAnimation,
        ],
    ),
    (
        Hero::Alpha,
        &[
            Buff::AlphaPerkReboot,
            Buff::AlphaPerkBasicAttackCooldownReduction,
        ],
    ),
    (
        Hero::Idris,
        &[
            Buff::IdrisPassiveBehaviors,
            Buff::IdrisStamina,
            Buff::IdrisPathHandler,
        ],
    ),
    (Hero::Tony, &[Buff::TonyPerkDurability]),
    (Hero::Varya, &[Buff::VaryaPassiveBehaviors]),
    (Hero::Inara, &[Buff::InaraPerk]),
];

fn definitions(template: u16) -> impl Iterator<Item = Buff> {
    PASSIVES
        .iter()
        .find(|(hero, _)| hero.as_raw() == template)
        .into_iter()
        .flat_map(|(_, buffs)| buffs.iter().copied())
        .chain([Buff::Standard5v5HeroTuning])
}

pub(crate) fn persists_through_death(prefix: BuffPrefix) -> bool {
    prefix.target == prefix.source
        && prefix.duration_bits == BuffApplication::INFINITE_DURATION_BITS
        && Buff::from_raw(prefix.definition).is_some_and(|buff| {
            buff == Buff::Standard5v5HeroTuning
                || PASSIVES.iter().any(|(_, buffs)| buffs.contains(&buff))
        })
}

/// Only the controller survives a seek. Neither variant of the per-shot
/// effect receives an explicit cancel or timeout in the reference stream.
pub(crate) fn transient_launcher(prefix: BuffPrefix) -> bool {
    prefix.definition == Buff::BaronPerkAAlternateTubes.as_raw()
        && prefix.target == prefix.source
        && prefix
            .target
            .checked_sub(u32::from(wire_id(0)))
            .is_some_and(|hero| {
                prefix.instance
                    != super::spawn_stage::periodic_instance(Buff::BaronPerkAAlternateTubes, hero)
            })
}

pub(crate) fn meter_update(hero: u32, count: u32) -> Message {
    halcyon_protocol::BuffStack {
        target: u32::from(wire_id(hero)),
        instance: super::spawn_stage::periodic_instance(Buff::AmaelEmpowerMeter, hero),
        count,
        suffix: &[],
    }
    .to_message()
    .expect("Amael empower meter")
}

/// Solo 1500 has a one-stack declaration followed by 0443 count=0 directly
/// after 03EF. A reconnect declares the current count without replaying the reset.
pub(crate) fn match_started(world: &World, out: &mut Vec<Message>) {
    if world.is_5v5_enabled() && world.tick == 0 {
        for hero in world
            .entities
            .iter_views()
            .filter(|e| e.type_id == Hero::Amael.as_raw())
        {
            out.push(meter_update(hero.id, 0));
        }
    }
}

pub(crate) fn append(world: &World, hero: ActorView<'_>, out: &mut Vec<Message>) {
    if !world.is_5v5_enabled() {
        return;
    }
    let actor = u32::from(wire_id(hero.id));
    for definition in definitions(hero.type_id) {
        let prefix = BuffPrefix {
            target: actor,
            source: actor,
            duration_bits: BuffApplication::INFINITE_DURATION_BITS,
            instance: super::spawn_stage::periodic_instance(definition, hero.id),
            definition: definition.as_raw(),
        };
        let application = BuffApplication {
            prefix,
            extras: Some(BuffExtras {
                stacks: if definition == Buff::AmaelEmpowerMeter && world.tick > 0 {
                    world.amael_empower_meter(hero.id) as u16
                } else {
                    1
                },
                words: [
                    0,
                    0,
                    u32::from(definition == Buff::BaronPerkAAlternateTubes),
                    0,
                ],
            }),
            suffix: &[],
        };
        out.push(application.to_message().expect("extended Rise self effect"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol_invariants_tests::confirm_solo_room;
    use halcyon_protocol::{Fields, Opcode};
    use std::collections::BTreeSet;

    #[test]
    fn static_effects_match_solo_actor_templates() {
        for (template, expected) in [
            (257, &[513, 1061][..]),
            (261, &[585, 586, 596, 1061]),
            (265, &[600, 619, 1061]),
            (268, &[682, 685, 1061]),
            (273, &[817, 819, 821, 1061]),
            (397, &[859, 1061]),
            (413, &[959, 1061]),
            (440, &[1156, 1061]),
            (925, &[1371, 1061]),
        ] {
            let actual = definitions(template).map(Buff::as_raw).collect::<Vec<_>>();
            assert_eq!(actual, expected);
            for &id in expected {
                assert_eq!(Buff::from_raw(id).unwrap().as_raw(), id);
            }
        }
    }

    fn self_effects(messages: &[Message]) -> BTreeSet<(u32, u16, u32)> {
        let mut seen = BTreeSet::new();
        for m in messages {
            if let Ok(Fields::BuffApplication(b)) = m.fields()
                && persists_through_death(b.prefix)
            {
                assert!(m.is(Opcode::ApplyBuffExtended));
                let extras = b.extras.unwrap();
                assert_eq!(
                    extras.words,
                    if b.prefix.definition == 586 {
                        [0, 0, 1, 0]
                    } else {
                        [0; 4]
                    }
                );
                if b.prefix.definition == 1371 {
                    assert!(extras.stacks <= 1);
                } else {
                    assert_eq!(extras.stacks, 1);
                }
                assert!(seen.insert((b.prefix.target, b.prefix.definition, b.prefix.instance)));
            }
        }
        seen
    }

    #[tokio::test]
    async fn amael_resets_the_declared_meter_only_at_match_start() {
        let (_rooms, _, shared, _rx, _) = confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        room.world.entities[0].type_id = Hero::Amael.as_raw();
        let mut opening = Vec::new();
        append(&room.world, room.world.entities.view(0), &mut opening);
        let Fields::BuffApplication(initial) = opening[0].fields().unwrap() else {
            panic!("meter")
        };
        assert_eq!(
            (initial.prefix.definition, initial.extras.unwrap().stacks),
            (1371, 1)
        );
        let mut updates = Vec::new();
        match_started(&room.world, &mut updates);
        let reset = updates[0].buff_stack().unwrap();
        assert_eq!(
            (reset.target, reset.instance, reset.count),
            (1500, initial.prefix.instance, 0)
        );
        room.world.tick = 200;
        let mut reconnect = Vec::new();
        append(&room.world, room.world.entities.view(0), &mut reconnect);
        match_started(&room.world, &mut reconnect);
        assert_eq!(reconnect.len(), 2);
        let Fields::BuffApplication(current) = reconnect[0].fields().unwrap() else {
            panic!("meter")
        };
        assert_eq!(current.prefix, initial.prefix);
        assert_eq!(current.extras.unwrap().stacks, 0);
    }

    #[tokio::test]
    async fn tuning_is_per_hero_stable_on_reconnect_and_absent_from_blitz() {
        let (_rooms, _, shared, _rx, first) = confirm_solo_room("5v5_bots_solo", None, None);
        let effects = self_effects(&first);
        assert_eq!(effects.iter().filter(|(_, id, _)| *id == 1061).count(), 10);
        assert_eq!(
            effects
                .iter()
                .map(|row| row.2)
                .collect::<BTreeSet<_>>()
                .len(),
            effects.len()
        );
        {
            let mut room = shared.lock().unwrap();
            room.world.tick = 600;
            let rejoin = super::super::solo_opening(&mut room, 0).unwrap();
            assert_eq!(self_effects(&rejoin), effects);
        }
        let (_rooms, _, _room, _rx, blitz) = confirm_solo_room("blitz_bots_solo", None, None);
        assert!(self_effects(&blitz).is_empty());
    }
}

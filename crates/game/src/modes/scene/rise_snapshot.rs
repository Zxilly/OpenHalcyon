//! Ordering for an already visibility-filtered Solo Rise replay or rejoin.
use crate::replication::{Batch, structure_effects::Opening};
use halcyon_data::EntityTemplate;
use halcyon_protocol::{EntitySpawnBody, Fields, HeroSpawnBody, Message, Opcode};
use std::{cmp::Reverse, collections::BTreeMap};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    Header,
    Hero,
    Dynamic,
    MarkerOrBaseShop(Reverse<u8>),
    Structure(u32),
    TurretAim,
}

fn entity_group(body: &EntitySpawnBody) -> Group {
    use EntityTemplate::*;
    match u16::try_from(body.template)
        .ok()
        .and_then(EntityTemplate::from_raw)
    {
        Some(
            MinimapIconSpawnCamp | MinimapIconBuffCamp | MinimapIconBlackclaw
            | MinimapIconGhostwing | BaseShop5v5,
        ) => Group::MarkerOrBaseShop(Reverse(body.slot)),
        _ => Opening::solo(body.slot)
            .filter(|profile| profile.actor() == body.actor)
            .map_or(Group::Dynamic, |profile| {
                Group::Structure(profile.first_instance())
            }),
    }
}

fn effect_target(message: &Message) -> Option<u32> {
    match message.known_opcode()? {
        Opcode::ModifyBuffStack => Some(message.buff_stack()?.target),
        Opcode::ApplyBuffCompact | Opcode::ApplyBuffExtended => match message.fields().ok()? {
            Fields::BuffApplication(buff) => Some(buff.prefix.target),
            _ => None,
        },
        _ => None,
    }
}

/// In c65272bb chunks 1..13 the 14 markers and two base shops precede
/// the structures in ascending first-effect order (each lane's three
/// towers together). All 3,111 applications follow compact declaration
/// order, then hero order. Preserve each target's own application order.
pub(crate) fn order(batch: &mut Batch) {
    let mut declarations = Vec::new();
    let mut effects = Vec::new();
    let mut timers = Vec::new();
    let mut targets = BTreeMap::new();
    let mut group = Group::Header;
    for (index, message) in batch.drain(..).enumerate() {
        if let Some(target) = effect_target(&message) {
            effects.push((target, message));
            continue;
        }
        match message.known_opcode() {
            Some(Opcode::HeroSpawn) => {
                group = Group::Hero;
                if let Ok(hero) = HeroSpawnBody::read_summary_prefix(&message.body) {
                    targets.insert(hero.actor, (true, group, index));
                }
            }
            Some(Opcode::EntitySpawn) => {
                group = Group::Dynamic;
                if let Ok((body, _)) = EntitySpawnBody::read_padded(&message.body) {
                    group = entity_group(&body);
                    targets.insert(body.actor, (false, group, index));
                }
            }
            Some(Opcode::PlayTargetAbility) => group = Group::TurretAim,
            Some(Opcode::ModifyCooldown) => {
                timers.push(message);
                continue;
            }
            _ => {}
        }
        // Keep movement, inventory timers and visibility rows with their spawn.
        declarations.push((group, message));
    }
    declarations.sort_by_key(|&(key, _)| key);
    effects.sort_by_cached_key(|(target, _)| targets.get(target).copied());
    batch.extend(declarations.into_iter().map(|(_, m)| m));
    batch.extend(effects.into_iter().map(|(_, m)| m));
    batch.extend(timers);
}

#[cfg(test)]
mod tests {
    use super::*;
    use halcyon_protocol::{BuffApplication, BuffPrefix, BuffStack, SoloStructure};

    #[test]
    fn rise_snapshot_groups_effects_by_declaration_across_both_sides() {
        let mut batch = vec![
            HeroSpawnBody::new(261, 0, 1518, 1, 18).encode(),
            SoloStructure::shop_can_icon_message(1518, 1540),
        ];
        // Supply all 26 structures in slot order, with their effects interleaved.
        for profile in (0..36).filter_map(SoloStructure::at_slot) {
            batch.push(profile.message(profile.actor()));
            batch.extend(Opening::solo(profile.slot()).unwrap().messages());
        }
        for team in [0, 1] {
            let (actor, _, spawn) = SoloStructure::base_shopkeeper(team).unwrap();
            batch.push(spawn);
            batch.extend(SoloStructure::shopkeeper_snapshot_buffs(actor));
        }
        batch.push(EntitySpawnBody::new(337, 0, 8470, 66, 2).encode());
        // Chunk 6 places instance 10462 before 10459 for this minion.
        for (instance, definition) in [(10462, 63), (10459, 962)] {
            batch.push(
                BuffApplication {
                    prefix: BuffPrefix {
                        source: 1518,
                        target: 8470,
                        instance,
                        definition,
                        duration_bits: 0x3900,
                    },
                    extras: None,
                    suffix: &[],
                }
                .to_message()
                .unwrap(),
            );
        }
        let stack = BuffStack {
            target: 8470,
            instance: 10459,
            count: 2,
            suffix: &[],
        }
        .to_message()
        .unwrap();
        batch.push(stack.clone());
        order(&mut batch);
        let (actors, effects) = batch.split_at(30);
        assert!(actors[0].is(Opcode::HeroSpawn));
        let spawns = actors[1..]
            .iter()
            .map(|m| {
                assert!(m.is(Opcode::EntitySpawn));
                EntitySpawnBody::read_body(&m.body).unwrap()
            })
            .collect::<Vec<_>>();
        assert_eq!(
            spawns.iter().map(|b| b.slot).collect::<Vec<_>>(),
            [
                66, 37, 36, 0, 1, 2, 3, 4, 5, 6, 7, 8, 24, 25, 9, 26, 27, 10, 28, 29, 11, 30, 31,
                12, 32, 33, 13, 34, 35
            ]
        );
        assert_eq!(effects[2], stack);
        let mut groups = effects.iter().filter_map(effect_target).collect::<Vec<_>>();
        groups.dedup();
        let mut expected = spawns.iter().map(|b| b.actor).collect::<Vec<_>>();
        expected.push(1518);
        assert_eq!(groups, expected);
        let instances = effects
            .iter()
            .filter_map(|m| match m.fields() {
                Ok(Fields::BuffApplication(app)) => Some(app.prefix.instance),
                _ => None,
            })
            .take(7)
            .collect::<Vec<_>>();
        assert_eq!(instances, [10462, 10459, 6599, 6600, 6592, 6593, 2014]);
    }
}

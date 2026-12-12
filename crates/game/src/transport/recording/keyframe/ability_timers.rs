//! Rise 048A rows keep opening registration order and type flags, but learned
//! skills reflect the 03F3 that was captured at the same checkpoint boundary.
use halcyon_data::{AbilitySlot as DataSlot, fnv1a_32_const, hero_ability_profile};
use halcyon_protocol::{HeroSpawnBody, InitCooldownBody};
use halcyon_sim::{AbilitySlot, World};
use std::collections::BTreeMap;

const CHARGES: usize = 0;
const CAPACITY: usize = 1;
const VARYA_A: u32 = fnv1a_32_const("Ability__Varya__A");
const VARYA_A_QUEUE: u32 = fnv1a_32_const("Ability__Varya__A_Queue");
const VARYA_QUEUE_SECONDS: f32 = 0.5;
const ALPHA_REBOOT: u32 = fnv1a_32_const("Reboot");
use crate::abilities::cooldowns::SHARED_ATTACK_KEY as SHARED_ATTACK;

struct LearnedSkill {
    configured: f32,
    remaining: f32,
    charges: u8,
    capacity: u8,
}

#[derive(Default)]
pub(super) struct RiseAbilityTimers {
    learned: BTreeMap<(u32, u32), LearnedSkill>,
}

impl RiseAbilityTimers {
    pub(super) fn capture(&mut self, world: &World, index: usize, hero: &HeroSpawnBody) {
        let actor = &world.entities[index];
        let Some(profile) = hero_ability_profile(actor.type_id) else {
            return;
        };
        let form = world.kit_form(actor.id);
        for (bar, slot) in
            DataSlot::ALL
                .into_iter()
                .zip([AbilitySlot::A, AbilitySlot::B, AbilitySlot::C])
        {
            let i = bar.ordinal();
            let Some(rank) = hero.ability_levels[i].checked_sub(1) else {
                continue;
            };
            let Some(capacity) = world.ability_charge_capacity(actor.id, slot) else {
                continue;
            };
            let cooldowns = world.kit_wire_cooldowns(actor.type_id, slot, form);
            let Some(&configured) = cooldowns.get(rank as usize) else {
                continue;
            };
            let key = fnv1a_32_const(profile.slot(bar, form).ability_id);
            let charges = hero.ability_cooldown_flags[i];
            // Baron A, c65272bb chunks 4 and 5: the next round takes 4.4 s
            // to reload in 03F3. One round is still usable, so 048A is ready.
            let remaining = if charges > 0 {
                0.
            } else {
                hero.ability_cooldowns[i]
            };
            self.learned.insert(
                (hero.actor, key),
                LearnedSkill {
                    configured,
                    remaining,
                    charges,
                    capacity,
                },
            );
        }
    }

    pub(super) fn apply(&self, init: &mut InitCooldownBody) {
        if let Some(skill) = self.learned.get(&(init.owner, init.key)) {
            init.value = skill.remaining;
            init.config_value = skill.configured;
            init.flags[CHARGES] = skill.charges;
            init.flags[CAPACITY] = skill.capacity;
        } else if init.key == VARYA_A_QUEUE && self.learned.contains_key(&(init.owner, VARYA_A)) {
            // The queue unlocks with A, but its timer is independent of A.
            init.config_value = VARYA_QUEUE_SECONDS;
            init.flags[CHARGES] = u8::from(init.value == 0.);
            init.flags[CAPACITY] = 1;
        } else if matches!(init.key, ALPHA_REBOOT | SHARED_ATTACK) {
            // Preserve the timer from 0428, including its expiry across seeks.
            init.flags[CHARGES] = u8::from(init.value == 0.);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Effects, Snapshot};
    use super::*;
    use crate::abilities::cooldowns;
    use crate::protocol_invariants_tests::confirm_solo_roster;
    use crate::replication::messages;
    use halcyon_protocol::{CooldownMode, Message, ModifyCooldownBody, Opcode, ce::NativeMode};
    use halcyon_sim::TICK_HZ;

    fn init(message: &Message) -> Option<InitCooldownBody> {
        if !message.is(Opcode::InitCooldown) {
            return None;
        }
        Some(InitCooldownBody::read_exact(&message.body).unwrap())
    }

    #[test]
    fn native_rise_skills_match_checkpoint_bytes_with_partial_and_empty_magazines() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 10, data).unwrap();
        world.use_sovereigns_rise_5v5(Some(data)).unwrap();
        // c65272bb chunks 4/8/12 (Baron A), 5 (Alpha B), and 4
        // (Varya A and A_Queue). The input bits come from each matching
        // 03F3 slot. The expected bytes are the native 048A bodies.
        for (name, slot, rank, available, remaining, raw) in [
            (
                "Baron",
                0,
                1,
                1,
                0x408d_0e01,
                [
                    0, 0, 5, 243, 134, 94, 192, 194, 0, 0, 0, 0, 64, 160, 0, 0, 1, 2, 1, 0, 1, 0,
                ],
            ),
            (
                "Baron",
                0,
                1,
                0,
                0x3eea_f165,
                [
                    0, 0, 5, 243, 134, 94, 192, 194, 62, 234, 241, 101, 64, 160, 0, 0, 0, 2, 1, 0,
                    1, 0,
                ],
            ),
            (
                "Baron",
                0,
                2,
                0,
                0x4043_b3b7,
                [
                    0, 0, 5, 243, 134, 94, 192, 194, 64, 67, 179, 183, 64, 144, 0, 0, 0, 2, 1, 0,
                    1, 0,
                ],
            ),
            (
                "Alpha",
                1,
                1,
                0,
                0x3f5f_1c34,
                [
                    0, 0, 5, 240, 180, 220, 41, 87, 63, 95, 28, 52, 64, 160, 0, 0, 0, 1, 1, 0, 1, 0,
                ],
            ),
            (
                "Varya",
                0,
                1,
                0,
                0x40b9_a63b,
                [
                    0, 0, 5, 238, 18, 25, 38, 11, 64, 185, 166, 59, 64, 224, 0, 0, 0, 1, 1, 0, 1, 0,
                ],
            ),
            (
                "Varya",
                0,
                1,
                0,
                0x40b9_a63b,
                [
                    0, 0, 5, 238, 97, 148, 73, 51, 0, 0, 0, 0, 63, 0, 0, 0, 1, 1, 1, 0, 1, 0,
                ],
            ),
        ] {
            world.select_hero(0, name, data).unwrap();
            let mut ranks = [0; 3];
            ranks[slot] = rank;
            world.entities.set_ability_ranks(0, ranks);
            let mut hero =
                messages::hero_spawn_body(Some(&world), world.entities.view(0), &[], Some(data));
            let expected = InitCooldownBody::read_exact(&raw).unwrap();
            hero.actor = expected.owner;
            hero.ability_cooldowns[slot] = f32::from_bits(remaining);
            hero.ability_cooldown_flags[slot] = available;
            let mut timers = RiseAbilityTimers::default();
            timers.capture(&world, 0, &hero);
            let mut opening = Vec::new();
            cooldowns::opening(&mut opening, &world.entities[0], NativeMode::SoloBots);
            let mut row = opening
                .iter()
                .filter_map(init)
                .find(|r| r.key == expected.key)
                .unwrap();
            row.owner = hero.actor;
            timers.apply(&mut row);
            assert_eq!(&row.encode().body[..], &raw, "{name} rank {rank}");
        }
    }

    #[tokio::test]
    async fn rise_seek_freezes_rank_and_charges_after_inventory_and_before_later_world_changes() {
        let (_rooms, _, shared, _rx, opening) =
            confirm_solo_roster("5v5_bots_solo", Some(&["Baron"]), None, None);
        let mut room = shared.lock().unwrap();
        let mut effects = Effects::default();
        effects.observe(0, &opening);
        let initial: Vec<_> = opening
            .iter()
            .filter_map(init)
            .filter(|row| row.owner == 1500)
            .collect();
        let baron_a = 0x865e_c0c2;
        assert!(
            initial
                .iter()
                .any(|r| r.key == baron_a && r.flags[..2] == [0, 0])
        );
        room.world.tick = 40 * TICK_HZ;
        room.world.entities.set_ability_ranks(0, [1, 0, 0]);
        let frozen = Snapshot::capture(&room, 0, room.world.tick);
        room.world.entities.set_ability_ranks(0, [2, 0, 0]);
        let later = Snapshot::capture(&room, 0, room.world.tick);
        // Stale live 0428s must not replace a usable charge in the captured 03F3.
        effects.observe(
            room.world.tick,
            &[ModifyCooldownBody::from_mode(1500, baron_a, 4., CooldownMode::Set).encode()],
        );
        for (snapshot, config) in [(frozen, 5.), (later, 4.5)] {
            let rows: Vec<_> = snapshot
                .render(&effects)
                .iter()
                .filter_map(init)
                .filter(|row| row.owner == 1500)
                .collect();
            let keys = rows.iter().map(|row| row.key).collect::<Vec<_>>();
            let mut expected = vec![0x6b3e_bf4f, 0x1b18_4adf];
            expected.extend(initial.iter().map(|row| row.key));
            assert_eq!(keys, expected);
            let a = rows.iter().find(|r| r.key == baron_a).unwrap();
            assert_eq!(
                (a.value, a.config_value, a.flags),
                (0., config, [2, 2, 1, 0, 1, 0])
            );
        }
    }

    #[test]
    fn rise_observed_reboot_and_shared_cooldowns_restore_readiness_at_expiry() {
        let mut effects = Effects::default();
        let timers = RiseAbilityTimers::default();
        for (key, seconds, config, flags) in [
            (0xcd86_19d8, 85., 0., [1, 1, 1, 1, 0, 0]),
            (0xd60c_580b, 0.35, 0.7, [1, 1, 0, 0, 0, 1]),
        ] {
            let row = InitCooldownBody {
                owner: 1520,
                key,
                value: 0.,
                config_value: config,
                flags,
            };
            effects.observe(
                0,
                &[
                    row.encode(),
                    ModifyCooldownBody::from_mode(1520, key, seconds, CooldownMode::Set).encode(),
                ],
            );
            for (tick, available) in [(1, 0), (85 * TICK_HZ, 1)] {
                let mut rows = Vec::new();
                effects.append_initializers(tick, 1520, &mut rows, Some(&timers));
                let active = rows.iter().filter_map(init).find(|r| r.key == key).unwrap();
                assert_eq!(active.flags[0], available);
                assert_eq!(&active.flags[1..], &flags[1..]);
                assert_eq!(active.config_value, config);
                assert_eq!(active.value > 0., available == 0);
            }
        }
    }
}

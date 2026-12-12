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
use crate::abilities::cooldowns::{SHARED_ATTACK_KEY as SHARED_ATTACK, rise_attack_timer};

struct LearnedSkill {
    configured: f32,
    remaining: f32,
    charges: u8,
    capacity: u8,
}

#[derive(Default)]
pub(super) struct RiseAbilityTimers {
    learned: BTreeMap<(u32, u32), LearnedSkill>,
    attack_recovery: BTreeMap<u32, f32>,
}

impl RiseAbilityTimers {
    pub(super) fn capture(&mut self, world: &World, index: usize, hero: &HeroSpawnBody) {
        let actor = &world.entities[index];
        if let Some(timer) = rise_attack_timer(world, index) {
            self.attack_recovery.insert(hero.actor, timer.value);
        }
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
            // A live 0428 (e.g. Alpha Core Charge) already owns this timer.
            // Ordinary attacks have no such event. Use the deadline frozen
            // with this hero's 03F3, without registering a second timer.
            if init.key == SHARED_ATTACK && init.value == 0. {
                init.value = self.attack_recovery.get(&init.owner).copied().unwrap_or(0.);
            }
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
    fn rise_implicit_shared_attack_preserves_native_flags_and_explicit_override() {
        // c65272bb, Tony 1521. Chunk 4 is ready. At chunk 13, 130.021s,
        // 0.268s after the swing, the remaining time exceeds config (0.7).
        let ready = [
            0, 0, 5, 241, 214, 12, 88, 11, 0, 0, 0, 0, 63, 51, 51, 51, 1, 1, 0, 0, 0, 1,
        ];
        let active = [
            0, 0, 5, 241, 214, 12, 88, 11, 63, 54, 187, 16, 63, 51, 51, 51, 0, 1, 0, 0, 0, 1,
        ];
        let mut timers = RiseAbilityTimers::default();
        let mut row = InitCooldownBody::read_exact(&ready).unwrap();
        timers
            .attack_recovery
            .insert(1521, f32::from_bits(0x3f36_bb10));
        timers.apply(&mut row);
        assert_eq!(&row.encode().body[..], &active);
        row.value = 0.35;
        timers.apply(&mut row);
        assert_eq!(row.value, 0.35);
        assert_eq!(row.flags, [0, 1, 0, 0, 0, 1]);
    }

    fn begin_basic_attack(world: &mut World) -> u64 {
        use halcyon_sim::{Command, Kind, Position};
        world.tick = 40 * TICK_HZ;
        let target = (1..world.entities.len())
            .find(|&i| {
                let e = &world.entities[i];
                e.kind == Kind::Hero && e.team != world.entities[0].team
            })
            .unwrap();
        let target_id = world.entities[target].id;
        world.entities.set_position(0, Position { x: 0., y: 0. });
        world
            .entities
            .set_position(target, Position { x: 1., y: 0. });
        world.command(1, Command::Attack(target_id)).unwrap();
        for _ in 0..6 {
            world.step();
            if world.basic_attack_recovery_ticks(1).unwrap() > 0 {
                break;
            }
        }
        let ticks = world.basic_attack_recovery_ticks(1).unwrap();
        assert!(ticks > 1);
        ticks
    }

    #[test]
    fn rise_implicit_attack_is_scoped_to_observed_heroes_and_map() {
        let data = halcyon_data::GameData::builtin();
        for (name, rise, has_timer) in [
            ("Alpha", true, true),
            ("Idris", true, true),
            ("Tony", true, true),
            ("Skye", true, true),
            ("Baron", true, false),
            ("Varya", true, false),
            ("Inara", false, false),
        ] {
            let mut world = World::from_data(3, 10, data).unwrap();
            if rise {
                world.use_sovereigns_rise_5v5(Some(data)).unwrap();
            } else {
                world.use_solo_mid_lane().unwrap();
            }
            world.select_hero(0, name, data).unwrap();
            begin_basic_attack(&mut world);
            assert_eq!(rise_attack_timer(&world, 0).is_some(), has_timer, "{name}");
            world.entities.set_hp(0, 0.);
            assert!(rise_attack_timer(&world, 0).is_none());
        }
    }

    #[tokio::test]
    async fn rise_attack_recovery_is_frozen_on_seek_and_rejoined_only_while_active() {
        let (_rooms, _, shared, _rx, opening) =
            confirm_solo_roster("5v5_bots_solo", Some(&["Inara"]), None, None);
        let mut room = shared.lock().unwrap();
        let mut effects = Effects::default();
        effects.observe(0, &opening);
        let shared_rows = |batch: &[Message]| {
            batch
                .iter()
                .filter_map(init)
                .filter(|r| r.owner == 1500 && r.key == SHARED_ATTACK)
                .collect::<Vec<_>>()
        };
        let [ready]: [InitCooldownBody; 1] = shared_rows(&opening).try_into().unwrap();
        assert_eq!((ready.value, ready.flags), (0., [1, 1, 0, 0, 0, 1]));
        let ticks = begin_basic_attack(&mut room.world);
        let frozen = Snapshot::capture(&room, 0, room.world.tick);
        let mut active = ready;
        active.value = ticks as f32 / TICK_HZ as f32;
        active.flags[0] = 0;
        let rejoin = crate::modes::scene::solo_opening(&mut room, 0).unwrap();
        assert_eq!(shared_rows(&rejoin), [active]);
        let rows: Vec<_> = rejoin
            .iter()
            .filter_map(init)
            .filter(|r| r.owner == 1500)
            .collect();
        assert_eq!(
            rows.iter().map(|r| r.key).collect::<Vec<_>>(),
            [0x6b3e_bf4f, 0x1b18_4adf, SHARED_ATTACK]
        );
        room.world.tick += ticks - 1;
        let last = Snapshot::capture(&room, 0, room.world.tick);
        room.world.tick += 1;
        let expired = Snapshot::capture(&room, 0, room.world.tick);
        let rejoin = crate::modes::scene::solo_opening(&mut room, 0).unwrap();
        assert!(shared_rows(&rejoin).is_empty());
        assert_eq!(shared_rows(&expired.render(&effects)), [ready]);
        assert_eq!(
            shared_rows(&last.render(&effects)),
            [InitCooldownBody {
                value: 1. / TICK_HZ as f32,
                ..active
            }]
        );
        assert_eq!(shared_rows(&frozen.render(&effects)), [active]);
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

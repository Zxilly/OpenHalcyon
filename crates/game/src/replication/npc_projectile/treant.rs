//! Solo Rise c65272bb #23487, #35344 and #42069. The reward fires from
//! the defeated treant's own slot to the last hitter, after the death and
//! before the bounty. The Healing Treant in #42188 fires 1.4 seconds later,
//! while its corpse still owns the slot. The simulation owns all rewards.

use super::{Message, Room, View};
use crate::{
    abilities::hero_wire::after_death_reveal,
    replication::{SeatTickFrame, messages::wire_id},
};
use halcyon_protocol::{
    DeathBody, Opcode, ProjectileAction, ProjectileFire, TreantOrbSelector, ce::KnownQueue,
};
use halcyon_sim::{
    Event, ObjectiveEvent,
    map_5v5::{TreantOrb, TreantRewardChange},
};

pub(super) const PROFILE: u32 = 0x164b_2635;

pub(super) fn valid_slots(source: u8, target: u8) -> bool {
    // Solo dynamic actors and the two five-hero slot ranges.
    (52..200).contains(&source) && (14..24).contains(&target)
}

fn fire(
    view: &View,
    source: u32,
    target: u32,
    projectile: u32,
    selector: TreantOrbSelector,
) -> Option<Message> {
    let from = view.slot(source)?;
    let to = view.slot(target)?;
    if !valid_slots(from, to) {
        return None;
    }
    ProjectileAction::FireTracked(ProjectileFire {
        projectile,
        profile_word: PROFILE,
        values: [0.],
        operand: selector as u16,
        slots: [from, from, to],
        padding: &[0; 5],
    })
    .message()
}

pub(super) fn collect(room: &mut Room, events: &[Event], frames: &mut [SeatTickFrame]) {
    if room.known_queue != Some(KnownQueue::SoloBots) || !room.world.is_5v5_enabled() {
        return;
    }
    for event in events {
        let Event::Objective(ObjectiveEvent::TreantReward {
            actor,
            source,
            change: TreantRewardChange::Launched { orb },
        }) = *event
        else {
            continue;
        };
        match orb {
            TreantOrb::Recovery => launch_on_death(room, source, actor, frames),
            TreantOrb::HealingBarrier => launch_from_corpse(room, source, actor, frames),
        }
    }
}

fn launch_on_death(room: &mut Room, id: u32, killer: u32, frames: &mut [SeatTickFrame]) {
    let victim = u32::from(wire_id(id));
    let source = u32::from(wire_id(killer));
    let projectile = room.ability_wire.projectile_ids.allocate();
    // #23484..23487 and #42067..42069: the corpse reveal comes first.
    let behind_death = |batch: &[Message]| {
        batch
            .iter()
            .position(|m| {
                m.is(Opcode::ActorDeath)
                    && DeathBody::read_body(&m.body)
                        .is_ok_and(|d| d.victim == victim && d.source == source)
            })
            .map(|index| after_death_reveal(batch, index, victim))
    };
    let shot = |view: &View| fire(view, id, killer, projectile, TreantOrbSelector::Recovery);
    for (view, frame) in room.scene_views.iter().zip(frames.iter_mut()) {
        let batch = &mut frame.phase4_impacts_health;
        if let Some(next) = behind_death(batch)
            && let Some(message) = shot(view)
        {
            batch.insert(next, message);
        }
    }
    room.splice_observer_scenes(|view, batch| {
        if let Some(message) = shot(view) {
            let next = behind_death(batch).unwrap_or(batch.len());
            batch.insert(next, message);
        }
    });
}

fn launch_from_corpse(room: &mut Room, id: u32, killer: u32, frames: &mut [SeatTickFrame]) {
    let projectile = room.ability_wire.projectile_ids.allocate();
    let shot = |view: &View| {
        fire(
            view,
            id,
            killer,
            projectile,
            TreantOrbSelector::HealingBarrier,
        )
    };
    for (view, frame) in room.scene_views.iter().zip(frames.iter_mut()) {
        frame.phase4_impacts_health.extend(shot(view));
    }
    room.project_observer_scenes(|view| shot(view).map(|msg| vec![msg]));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::abilities::hero_wire::{order_treant_orbs, packets::apply_buff};
    use crate::transport::Delivery;
    use halcyon_data::{BotDifficulty, EntityTemplate};
    use halcyon_protocol::{
        ActorResource, BuffDefinition, EntitySpawnBody, Fields, HeroSpawnBody, ResourceChange,
    };
    use halcyon_sim::{Command, map_5v5::CAMP_SPAWN_TICK};

    #[test]
    fn c65272bb_uses_the_receivers_slots_and_loses_the_source_on_reuse() {
        let mut view = View::default();
        let camp = |actor| EntitySpawnBody::new(326, 0, actor, 91, 0).encode();
        view.declarations(&[camp(9205)]);
        assert!(fire(&view, 7706, 18, 12194, TreantOrbSelector::Recovery).is_none());
        view.declarations(&[HeroSpawnBody::new(397, 0, 1517, 1, 17).encode()]);
        let message = fire(&view, 7706, 18, 12194, TreantOrbSelector::Recovery).unwrap();
        assert!(message.is(Opcode::FireProjectile));
        // c65272bb #23487, including the five trailing zero bytes.
        assert_eq!(
            message.body,
            [
                0, 0, 0x2f, 0xa2, 0x16, 0x4b, 0x26, 0x35, 0, 0, 0, 0, 0, 0x2e, 0x5b, 0x5b, 0x11, 0,
                0, 0, 0, 0
            ]
        );
        assert!(super::super::recordable(&message));
        view.declarations(&[camp(9206)]);
        assert!(fire(&view, 7706, 18, 12194, TreantOrbSelector::Recovery).is_none());
        assert!(fire(&view, 18, 7707, 12194, TreantOrbSelector::Recovery).is_none());
    }

    #[test]
    fn c65272bb_camp_corpse_reveal_matches_the_recorded_bytes() {
        const TREANT: u32 = 9205 - 1499;
        const INSTANCE: u32 = 0x2fa0;
        let reveal = crate::replication::attack_reveal_buff_message(
            TREANT,
            INSTANCE,
            BuffDefinition::Revealed,
        )
        .unwrap();
        assert!(reveal.is(Opcode::ApplyBuffCompact));
        // c65272bb #23486: the corpse is both target and source.
        assert_eq!(
            reveal.body,
            [
                0, 0, 0x23, 0xf5, 0, 0, 0x23, 0xf5, 0x40, 0x66, 0, 0, 0x2f, 0xa0, 0, 0x3d, 0, 0, 0,
                0, 0, 0
            ]
        );
    }

    fn is_grant(message: &Message, target: u32, definition: BuffDefinition) -> bool {
        message.is(Opcode::ApplyBuffCompact)
            && matches!(message.fields(), Ok(Fields::BuffApplication(grant))
                if grant.prefix.target == target
                    && grant.prefix.definition == definition.as_raw())
    }

    /// c65272bb #23484..23487. Another kill on the same tick must not
    /// attract the orb, and an unrelated grant must stay where it was.
    #[test]
    fn treant_orb_follows_its_own_death_and_precedes_the_projectile() {
        const HERO: u32 = 1517;
        const TREANT: u32 = 9205;
        const MINION: u32 = 9300;
        const ORB_SECONDS: f32 = 90.;

        let grant = |actor, instance, definition, seconds| {
            apply_buff(actor, actor, instance, definition, seconds).unwrap()
        };
        let death = |victim| Message::actor_death(victim, HERO);
        let reveal = |actor, instance| grant(actor, instance, BuffDefinition::Revealed, 2.2);
        let mut view = View::default();
        view.declarations(&[
            EntitySpawnBody::new(326, 0, TREANT, 91, 0).encode(),
            HeroSpawnBody::new(397, 0, HERO, 1, 17).encode(),
        ]);
        let shot = fire(&view, TREANT - 1499, 18, 12194, TreantOrbSelector::Recovery).unwrap();
        for definition in [
            BuffDefinition::JungleCrystalOrb5v5,
            BuffDefinition::JungleWeaponOrb5v5,
        ] {
            let orb = grant(HERO, 12193, definition, ORB_SECONDS);
            let boots = grant(HERO, 7, BuffDefinition::ItemSprintBoots, -1.);
            let kill = [death(TREANT), reveal(TREANT, 12192)];
            let other = [death(MINION), reveal(MINION, 12200)];

            let bytes = |batch: &[Message]| -> Vec<_> {
                batch.iter().map(|m| (m.opcode, m.body.clone())).collect()
            };
            let mut batch = vec![orb.clone(), boots.clone()];
            batch.extend(kill.iter().cloned());
            batch.push(shot.clone());
            batch.extend(other.iter().cloned());
            let mut expected = vec![boots.clone()];
            expected.extend(kill.iter().cloned());
            expected.extend([orb.clone(), shot.clone()]);
            expected.extend(other.iter().cloned());
            order_treant_orbs(&mut batch);
            assert_eq!(bytes(&batch), bytes(&expected));
            order_treant_orbs(&mut batch);
            assert_eq!(bytes(&batch), bytes(&expected));

            // Observers collect the grant after the whole combat frame.
            let mut batch = vec![boots.clone()];
            batch.extend(kill.iter().cloned());
            batch.push(shot.clone());
            batch.extend(other.iter().cloned());
            batch.push(orb.clone());
            order_treant_orbs(&mut batch);
            assert_eq!(bytes(&batch), bytes(&expected));

            // The treant may also be the later of the two kills.
            let mut batch = vec![orb.clone()];
            batch.extend(other.iter().chain(&kill).cloned());
            batch.push(shot.clone());
            order_treant_orbs(&mut batch);
            assert!(is_grant(&batch[4], HERO, definition));
            assert!(batch[5].is(Opcode::FireProjectile));

            // A receiver without the death keeps the grant in place.
            let mut batch = vec![orb.clone(), boots.clone()];
            order_treant_orbs(&mut batch);
            assert!(is_grant(&batch[0], HERO, definition));
        }
    }

    #[tokio::test]
    async fn solo_treant_last_hit_projects_once_after_death_and_before_gold() {
        for (difficulty, template, bounty) in [
            (BotDifficulty::Medium, EntityTemplate::GoldTreant, 220.),
            (BotDifficulty::VeryEasy, EntityTemplate::CrystalTreant, 80.),
            (BotDifficulty::VeryEasy, EntityTemplate::WeaponTreant, 80.),
            (BotDifficulty::Medium, EntityTemplate::HealingTreant, 50.),
            (BotDifficulty::VeryEasy, EntityTemplate::BigBear, 90.),
        ] {
            let (_rooms, _, shared, mut rx, _) =
                crate::protocol_invariants_tests::confirm_solo_room(
                    "5v5_bots_solo",
                    None,
                    Some(difficulty),
                );
            let mut room = shared.lock().unwrap();
            room.world.tick = CAMP_SPAWN_TICK - 1;
            room.tick();
            let index = room
                .world
                .entities
                .iter()
                .position(|e| e.type_id == template.as_raw())
                .unwrap();
            let victim = room.world.entities[index].id;
            let killer = room.world.entities[0].id;
            let mut observer = room.test_spectator(&[0, index]);
            let camp_slot = room.scene_views[0].slot(victim).unwrap();
            let hero_slot = room.scene_views[0].slot(killer).unwrap();
            let pos = room.world.entities.position(index);
            room.world.entities.set_position(0, pos);
            room.world.entities.set_hp(index, 1.);
            let before = room
                .world
                .player_score(killer)
                .unwrap()
                .gold_income
                .last_hit_bounties;
            room.world.command(killer, Command::Attack(victim)).unwrap();
            for _ in 0..50 {
                room.tick();
                if room.world.entities.gameplay_index(victim).is_none() {
                    break;
                }
            }
            assert_eq!(
                room.world
                    .player_score(killer)
                    .unwrap()
                    .gold_income
                    .last_hit_bounties
                    - before,
                bounty as u64
            );
            let batch: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
                .flat_map(Delivery::into_records)
                .collect();
            let hero = u32::from(wire_id(killer));
            let camp = u32::from(wire_id(victim));
            let observed: Vec<_> = std::iter::from_fn(|| observer.try_recv().ok())
                .flatten()
                .collect();
            let death = batch
                .iter()
                .position(|m| {
                    m.is(Opcode::ActorDeath)
                        && DeathBody::read_body(&m.body).is_ok_and(|d| {
                            d.source == hero && d.victim == u32::from(wire_id(victim))
                        })
                })
                .unwrap();
            let is_reveal = |m: &Message| is_grant(m, camp, BuffDefinition::Revealed);
            assert!(is_reveal(&batch[death + 1]));
            // A camp that fought back also carries its earlier attack reveal.
            assert_eq!(batch[death..].iter().filter(|m| is_reveal(m)).count(), 1);
            // 0430, 043E/61, the stat orb if any and the recovery shot stay
            // contiguous for seats and observers alike.
            let orb = match template {
                EntityTemplate::CrystalTreant => Some(BuffDefinition::JungleCrystalOrb5v5),
                EntityTemplate::WeaponTreant => Some(BuffDefinition::JungleWeaponOrb5v5),
                _ => None,
            };
            let recovers = orb.is_some() || template == EntityTemplate::GoldTreant;
            let kill_len = 2 + usize::from(orb.is_some()) + usize::from(recovers);
            for stream in [&batch, &observed] {
                let start = stream
                    .iter()
                    .position(|m| {
                        m.is(Opcode::ActorDeath)
                            && DeathBody::read_body(&m.body).is_ok_and(|d| d.victim == camp)
                    })
                    .unwrap();
                let kill = &stream[start..start + kill_len];
                assert!(is_reveal(&kill[1]));
                if let Some(orb) = orb {
                    assert!(is_grant(&kill[2], hero, orb));
                    assert_eq!(stream.iter().filter(|m| is_grant(m, hero, orb)).count(), 1);
                }
                let shots = |records: &[Message]| {
                    records
                        .iter()
                        .filter(|m| m.is(Opcode::FireProjectile))
                        .filter(|m| {
                            matches!(
                                ProjectileAction::read_body(Opcode::FireProjectile, &m.body),
                                Some(ProjectileAction::FireTracked(f)) if f.profile_word == PROFILE
                            )
                        })
                        .count()
                };
                assert_eq!(shots(stream), usize::from(recovers));
                assert_eq!(shots(&kill[kill_len - 1..]), usize::from(recovers));
            }
            let payments: Vec<_> = batch
                .iter()
                .enumerate()
                .filter_map(|(i, m)| {
                    let change = ResourceChange::read(m)?;
                    (change.actor == hero
                        && change.resource() == ActorResource::SpendableGold
                        && change.value == bounty)
                        .then_some((i, change.flags))
                })
                .collect();
            let [(gold, flags)] = payments.as_slice() else {
                panic!("expected one {template:?} bounty")
            };
            // No recorded match defeats a Weapon Treant. Its bounty keeps the
            // shared policy, and only the orb is checked here.
            let recorded = template != EntityTemplate::WeaponTreant;
            assert_eq!(*flags, [u8::from(!recorded), 0]);
            // All ten c65272bb camp kills follow spendable gold immediately
            // with both creep counters, then XP for the same last hitter.
            for (offset, resource) in [(1, 14), (2, 15), (3, 8)] {
                if !recorded {
                    break;
                }
                let change = ResourceChange::read(&batch[gold + offset]).unwrap();
                assert_eq!(
                    (change.actor, change.index, change.flags),
                    (hero, resource, [1, 0])
                );
            }
            let shots: Vec<_> = batch
                .iter()
                .enumerate()
                .filter_map(|(i, m)| {
                    let ProjectileAction::FireTracked(f) =
                        ProjectileAction::read_body(m.known_opcode()?, &m.body)?
                    else {
                        return None;
                    };
                    (f.profile_word == 0x164b_2635).then_some((i, f.operand, f.slots))
                })
                .collect();
            if matches!(
                template,
                EntityTemplate::CrystalTreant
                    | EntityTemplate::GoldTreant
                    | EntityTemplate::WeaponTreant
            ) {
                // 0430, the corpse's 043E/61, the stat orb, then the shot.
                let next = after_death_reveal(&batch, death, camp);
                let shot = next + usize::from(orb.is_some());
                if let Some(orb) = orb {
                    let grants: Vec<_> = batch
                        .iter()
                        .enumerate()
                        .filter_map(|(i, m)| is_grant(m, hero, orb).then_some(i))
                        .collect();
                    assert_eq!(grants, [next]);
                }
                assert_eq!(shots, [(shot, 46, [camp_slot, camp_slot, hero_slot])]);
                assert!(shot < *gold);
            } else {
                assert!(shots.is_empty());
            }
        }
    }

    #[test]
    fn c65272bb_healing_orb_leaves_the_corpse_slot_with_its_own_operand() {
        let mut view = View::default();
        view.declarations(&[
            EntitySpawnBody::new(323, 0, 9208, 94, 0).encode(),
            HeroSpawnBody::new(397, 0, 1517, 1, 17).encode(),
        ]);
        let message = fire(&view, 7709, 18, 0x3514, TreantOrbSelector::HealingBarrier).unwrap();
        assert!(message.is(Opcode::FireProjectile));
        // c65272bb #42188.
        assert_eq!(
            message.body,
            [
                0, 0, 0x35, 0x14, 0x16, 0x4b, 0x26, 0x35, 0, 0, 0, 0, 0, 0x2d, 0x5e, 0x5e, 0x11, 0,
                0, 0, 0, 0
            ]
        );
        assert!(super::super::recordable(&message));
    }

    #[tokio::test]
    async fn healing_treant_orb_lands_and_survives_a_seek_and_a_rejoin() {
        use crate::transport::recording::keyframe::Snapshot;
        use halcyon_protocol::{BuffDefinition, BuffExtras, Fields};
        let (_rooms, _, shared, mut rx, _) = crate::protocol_invariants_tests::confirm_solo_room(
            "5v5_bots_solo",
            None,
            Some(BotDifficulty::VeryEasy),
        );
        let mut room = shared.lock().unwrap();
        room.world.tick = CAMP_SPAWN_TICK - 1;
        room.tick();
        let index = room
            .world
            .entities
            .iter()
            .position(|e| e.type_id == EntityTemplate::HealingTreant.as_raw())
            .unwrap();
        let victim = room.world.entities[index].id;
        let killer = room.world.entities[0].id;
        let source = u32::from(wire_id(victim));
        let hero = u32::from(wire_id(killer));
        let camp_slot = room.scene_views[0].slot(victim).unwrap();
        let hero_slot = room.scene_views[0].slot(killer).unwrap();
        let pos = room.world.entities.position(index);
        room.world.entities.set_position(0, pos);
        room.world.entities.set_hp(index, 1.);
        room.world.command(killer, Command::Attack(victim)).unwrap();
        let mut timeline = Vec::new();
        let mut records = || {
            std::iter::from_fn(|| rx.try_recv().ok())
                .flat_map(Delivery::into_records)
                .collect::<Vec<_>>()
        };
        let initial_base = records();
        timeline.push((CAMP_SPAWN_TICK, initial_base));
        for _ in 0..50 {
            room.tick();
            timeline.push((room.world.tick, records()));
            if room.world.entities.gameplay_index(victim).is_none() {
                break;
            }
        }
        let shot = |m: &Message| {
            let ProjectileAction::FireTracked(f) =
                ProjectileAction::read_body(m.known_opcode()?, &m.body)?
            else {
                return None;
            };
            (f.profile_word == PROFILE).then_some((f.operand, f.slots))
        };
        let buff = |m: &Message| {
            let Fields::BuffApplication(app) = m.fields().ok()? else {
                return None;
            };
            (app.prefix.target == hero).then_some((app.prefix, app.extras))
        };
        assert!(
            timeline
                .iter()
                .flat_map(|(_, batch)| batch)
                .all(|m| shot(m).is_none())
        );

        for _ in 0..27 {
            room.tick();
            let waiting = records();
            assert!(waiting.iter().all(|m| shot(m).is_none()));
            timeline.push((room.world.tick, waiting));
        }
        room.tick();
        let launch = records();
        assert_eq!(
            launch.iter().filter_map(shot).collect::<Vec<_>>(),
            [(45, [camp_slot, camp_slot, hero_slot])]
        );
        timeline.push((room.world.tick, launch));
        for _ in 0..13 {
            room.tick();
            let flight = records();
            assert!(flight.iter().all(|m| buff(m).is_none()));
            timeline.push((room.world.tick, flight));
        }
        room.world.entities.set_level(0, 2);
        let mut observer = room.test_spectator(&[0]);
        room.tick();
        let landing = records();
        let observed: Vec<_> = std::iter::from_fn(|| observer.try_recv().ok())
            .flatten()
            .collect();
        let grants: Vec<_> = landing.iter().filter_map(buff).collect();
        let [(recovery, None), (barrier, None)] = grants[..] else {
            panic!("unexpected grants {grants:?}")
        };
        assert_eq!((recovery.definition, barrier.definition), (220, 221));
        assert_eq!(barrier.instance, recovery.instance + 1);
        for prefix in [recovery, barrier] {
            assert_eq!((prefix.source, prefix.duration_bits), (source, 0x4b80));
        }
        assert_eq!(observed.iter().filter_map(buff).collect::<Vec<_>>(), grants);
        for batch in [&landing, &observed] {
            let barriers: Vec<_> = batch
                .iter()
                .filter_map(ResourceChange::read)
                .filter(|c| c.actor == hero && c.resource() == ActorResource::Barrier)
                .map(|c| (c.value.to_bits(), c.set_mode, c.flags))
                .collect();
            assert_eq!(barriers, [(0x42e3_45d1, 0, [1, 0])]);
        }
        let heal = Message::health_impact(hero, source, f32::from_bits(0x4107_c1f0), 5, 0, 0);
        assert_eq!(landing.iter().filter(|m| **m == heal).count(), 1);
        timeline.push((room.world.tick, landing));

        for _ in 0..7 {
            room.tick();
            timeline.push((room.world.tick, records()));
        }
        let expected = [recovery, barrier].map(|mut prefix| {
            prefix.set_duration(15. - 7. / 20.);
            (
                prefix,
                Some(BuffExtras {
                    stacks: 1,
                    words: [0; 4],
                }),
            )
        });
        let seek = Snapshot::capture(&room, 0, room.world.tick).render_timeline(&timeline);
        let rejoin = crate::modes::scene::solo_opening(&mut room, 0).unwrap();
        for batch in [&seek, &rejoin] {
            let mut grants: Vec<_> = batch.iter().filter_map(buff).collect();
            // The opening also restores permanent map buffs. Any other
            // grant, including a self-sourced Protector Contract, is extra.
            grants.retain(|(prefix, _)| {
                prefix.definition != BuffDefinition::Standard5v5HeroTuning.as_raw()
                    && prefix.definition != BuffDefinition::RiverAuraChecker.as_raw()
            });
            assert_eq!(grants, expected);
        }
    }
}

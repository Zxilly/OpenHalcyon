//! Solo Rise c65272bb #23487, #35344 and #42069. The reward fires from
//! the defeated treant's own slot to the last hitter, after the death and
//! before the bounty. The simulation owns all rewards and healing.

use super::{Message, Room, Shot, View};
use crate::replication::{SeatTickFrame, messages::wire_id};
use halcyon_data::EntityTemplate;
use halcyon_protocol::{DeathBody, Opcode, ProjectileAction, ProjectileFire, ce::KnownQueue};
use halcyon_sim::{Event, ProgressionEvent, RewardSource};

pub(super) const PROFILE: u32 = 0x164b_2635;
pub(super) const OPERAND: u16 = 46;

pub(super) fn valid_slots(source: u8, target: u8) -> bool {
    // Solo dynamic actors and the two five-hero slot ranges.
    (52..200).contains(&source) && (14..24).contains(&target)
}

fn fire(view: &View, source: u32, target: u32, projectile: u32) -> Option<Message> {
    let from = view.slot(source)?;
    let to = view.slot(target)?;
    if !valid_slots(from, to) {
        return None;
    }
    ProjectileAction::FireTracked(ProjectileFire {
        projectile,
        profile_word: PROFILE,
        values: [0.],
        operand: OPERAND,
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
        let Event::Progression(ProgressionEvent::GoldAward {
            id: killer,
            reward:
                RewardSource::CampLastHit {
                    victim: id,
                    template,
                },
            ..
        }) = *event
        else {
            continue;
        };
        // The Healing Treant in #28990 uses a different, delayed action.
        if !matches!(
            EntityTemplate::from_raw(template),
            Some(EntityTemplate::CrystalTreant | EntityTemplate::GoldTreant)
        ) {
            continue;
        }
        let victim = u32::from(wire_id(id));
        let source = u32::from(wire_id(killer));
        let projectile = Shot::allocate_id(&mut room.next_hero_projectile_wire_id);
        for (view, frame) in room.scene_views.iter().zip(frames.iter_mut()) {
            let batch = &mut frame.phase4_impacts_health;
            let Some(index) = batch.iter().position(|m| {
                m.is(Opcode::ActorDeath)
                    && DeathBody::read_body(&m.body)
                        .is_ok_and(|d| d.victim == victim && d.source == source)
            }) else {
                continue;
            };
            if let Some(message) = fire(view, id, killer, projectile) {
                batch.insert(index + 1, message);
            }
        }
        room.project_observer_scenes(|view| {
            fire(view, id, killer, projectile).map(|msg| vec![msg])
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::Delivery;
    use halcyon_data::BotDifficulty;
    use halcyon_protocol::{ActorResource, EntitySpawnBody, HeroSpawnBody, ResourceChange};
    use halcyon_sim::{Command, map_5v5::CAMP_SPAWN_TICK};

    #[test]
    fn c65272bb_uses_the_receivers_slots_and_loses_the_source_on_reuse() {
        let mut view = View::default();
        let camp = |actor| EntitySpawnBody::new(326, 0, actor, 91, 0).encode();
        view.declarations(&[camp(9205)]);
        assert!(fire(&view, 7706, 18, 12194).is_none());
        view.declarations(&[HeroSpawnBody::new(397, 0, 1517, 1, 17).encode()]);
        let message = fire(&view, 7706, 18, 12194).unwrap();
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
        assert!(fire(&view, 7706, 18, 12194).is_none());
        assert!(fire(&view, 18, 7707, 12194).is_none());
    }

    #[tokio::test]
    async fn solo_treant_last_hit_projects_once_after_death_and_before_gold() {
        for (difficulty, template, bounty) in [
            (BotDifficulty::Medium, EntityTemplate::GoldTreant, 220.),
            (BotDifficulty::VeryEasy, EntityTemplate::CrystalTreant, 80.),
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
            let death = batch
                .iter()
                .position(|m| {
                    m.is(Opcode::ActorDeath)
                        && DeathBody::read_body(&m.body).is_ok_and(|d| {
                            d.source == hero && d.victim == u32::from(wire_id(victim))
                        })
                })
                .unwrap();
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
            assert_eq!(*flags, [0, 0]);
            // All ten c65272bb camp kills follow spendable gold immediately
            // with both creep counters, then XP for the same last hitter.
            for (offset, resource) in [(1, 14), (2, 15), (3, 8)] {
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
                EntityTemplate::CrystalTreant | EntityTemplate::GoldTreant
            ) {
                assert_eq!(shots, [(death + 1, 46, [camp_slot, camp_slot, hero_slot])]);
                assert!(death + 1 < *gold);
            } else {
                assert!(shots.is_empty());
            }
        }
    }
}

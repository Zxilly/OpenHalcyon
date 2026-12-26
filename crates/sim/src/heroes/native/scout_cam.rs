//! Device hits are one-point transactions. They never enter the ordinary
//! damage pipeline, even when they carry an attacker passive.
use crate::{BasicItem, ItemEvent, Room};

/// The device owns the layers because a camera has no combat actor slot.
pub struct CameraShred {
    pub source: u32,
    pub expires: u64,
    pub per_stack: f32,
    pub capacity: usize,
}

impl ItemEvent {
    /// 2f7085e8 #36774..76, #37418..20. Only a resolved hit triggers
    /// Bonesaw, including the last hit after the camera has despawned.
    pub fn scout_cam_shred(&self, world: &Room<'_>) -> Option<CameraShred> {
        let Self::ScoutCamHit { source, .. } = *self else {
            return None;
        };
        if !world.state.independent_bonesaw_stacks {
            return None;
        }
        let attacker = world.entities.gameplay_index(source)?;
        let rules = world.state.shop.effect_rules.passive;
        (world.entities[attacker].has_item(BasicItem::Bonesaw) && rules.bonesaw_max_stacks != 0)
            .then_some(CameraShred {
                source,
                expires: world.tick.saturating_add(rules.bonesaw_duration),
                per_stack: rules.bonesaw_shred,
                capacity: usize::from(rules.bonesaw_max_stacks),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AralStarter, Command, Event, TICK_HZ, World};

    #[test]
    fn bonesaw_camera_ledger_counts_resolved_hits_and_one_final_bounty() {
        use crate::{ProgressionEvent, RewardSource};

        let mut world = World::new(19, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        world.enable_independent_bonesaw_stacks();
        let point = crate::Position { x: 0., y: 10. };
        for seat in [0, 1] {
            let actor = world.entities[seat].id;
            if seat == 1 {
                world.entities.set_gold(seat, 50_000);
                world.purchase(actor, BasicItem::Bonesaw).unwrap();
            }
            world.entities.set_position(seat, point);
            world
                .command(
                    actor,
                    Command::DeployVisionTotem {
                        point,
                        instance: AralStarter::VisionTotem.grant().instance,
                    },
                )
                .unwrap();
        }
        // The opposing camera keeps the aged device exposed. At 79 s
        // it has just over two HP left before any attacks.
        let initial = *world.vision_devices().next().unwrap();
        let device = initial.id;
        world.tick = 79 * TICK_HZ;
        world.command(2, Command::Attack(device)).unwrap();
        let mut hits = 0;
        let mut bounty = 0;
        for _ in 0..8 * TICK_HZ {
            for event in world.step() {
                match event {
                    Event::Item(
                        ref item @ ItemEvent::ScoutCamHit {
                            source: 2,
                            device: id,
                            killed,
                        },
                    ) if id == device => {
                        hits += 1;
                        assert_eq!(killed, hits == 3);
                        let shred = item.scout_cam_shred(&world).unwrap();
                        assert_eq!((shred.source, shred.expires), (2, world.tick + 3 * TICK_HZ));
                    }
                    Event::Item(ref item) => assert!(item.scout_cam_shred(&world).is_none()),
                    Event::Progression(ProgressionEvent::GoldAward {
                        id: 2,
                        amount,
                        reward: RewardSource::ScoutCam { device: id },
                    }) => {
                        assert_eq!((id, hits, amount), (device, 3, 5));
                        bounty += u64::from(amount);
                    }
                    Event::Combat(crate::CombatEvent::Damage { target, .. })
                        if target == device =>
                    {
                        panic!("device hit also entered the actor damage ledger");
                    }
                    _ => {}
                }
            }
            let remaining = initial.cam_health(world.tick) - hits as f32;
            let actual = world.vision_devices().find(|cam| cam.id == device);
            assert_eq!(
                actual.map(|cam| cam.cam_health(world.tick)),
                (remaining > 0.).then_some(remaining)
            );
            assert_eq!(
                world.player_score(2).unwrap().gold_income.last_hit_bounties,
                bounty
            );
        }
        assert_eq!((hits, bounty), (3, 5));
    }

    #[test]
    fn bonesaw_on_a_scout_cam_requires_a_successful_hit_and_never_changes_hit_damage() {
        let mut w = World::new(19, 6);
        w.use_six_human_roster().unwrap();
        w.use_aral_lane().unwrap();
        w.entities.set_gold(1, 50_000);
        w.purchase(2, BasicItem::Bonesaw).unwrap();
        let point = w.entities.position(0);
        w.command(
            1,
            Command::DeployVisionTotem {
                point,
                instance: AralStarter::VisionTotem.grant().instance,
            },
        )
        .unwrap();
        let device = w.vision_devices().next().unwrap().id;
        assert!(w.command(2, Command::HitScoutCam { device }).is_err());
        w.entities.set_position(1, point);
        w.command(2, Command::HitScoutCam { device }).unwrap();
        let events = w.step();
        let hit = events
            .iter()
            .find_map(|event| match event {
                Event::Item(
                    item @ ItemEvent::ScoutCamHit {
                        source: 2,
                        killed: false,
                        ..
                    },
                ) => Some(item),
                _ => None,
            })
            .unwrap();
        assert!(hit.scout_cam_shred(&w).is_none());
        w.enable_independent_bonesaw_stacks();
        let proc = hit.scout_cam_shred(&w).unwrap();
        assert_eq!(
            (
                proc.source,
                proc.per_stack,
                proc.capacity,
                proc.expires - w.tick
            ),
            (2, 0.1, 5, 3 * TICK_HZ)
        );
        assert!(
            ItemEvent::ScoutCamAttack {
                source: 2,
                device,
                face: true
            }
            .scout_cam_shred(&w)
            .is_none()
        );
        assert!(
            ItemEvent::ScoutCamHit {
                source: 1,
                device,
                killed: false
            }
            .scout_cam_shred(&w)
            .is_none()
        );
        assert!(w.vision_devices().next().unwrap().cam_health(w.tick) <= 4.);
    }
}

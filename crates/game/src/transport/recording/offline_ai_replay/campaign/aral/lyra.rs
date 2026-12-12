//! Bind each visible heavy missile to the simulation balance before the shot.
//! This is offline test evidence only. No witness fields enter the VGR.

use super::{CombatEvent, Event, Message, Opcode, Path, wire_id};
use crate::replication::slots::tower_aggro::View;
use halcyon_protocol::ProjectileAction;
use serde::Serialize;
use sha2::{Digest, Sha256};

#[derive(Serialize)]
struct Release {
    record: usize,
    actor: u32,
    projectile: u32,
    energy_bits: u32,
}

#[derive(Default, Serialize)]
pub(super) struct Evidence {
    live_sha256: String,
    shots: Vec<Release>,
}

impl Evidence {
    pub(super) fn observe(
        &mut self,
        view: &View,
        events: &[Event],
        messages: &[Message],
        previous: usize,
    ) {
        for event in events {
            let Event::Combat(CombatEvent::LyraProjectile {
                source,
                target,
                heavy: Some(release),
                ..
            }) = *event
            else {
                continue;
            };
            let (Some(owner), Some(victim)) = (view.slot(source), view.slot(target)) else {
                continue;
            };
            // Wire projectile numbers are allocated separately. Match the same
            // tick, both source slots and the target before recording that ID.
            let mut launches = messages.iter().enumerate().filter_map(|(index, message)| {
                if !message.is(Opcode::FireProjectile) {
                    return None;
                }
                let ProjectileAction::FireTracked(shot) =
                    ProjectileAction::read_body(Opcode::FireProjectile, &message.body)?
                else {
                    return None;
                };
                (shot.slots == [owner, owner, victim]
                    && shot.operand == halcyon_data::LYRA_HEAVY_PROJECTILE.operand)
                    .then_some((index, shot.projectile))
            });
            if let Some((index, projectile)) = launches.next() {
                assert!(launches.next().is_none(), "ambiguous Lyra release");
                self.shots.push(Release {
                    record: previous + index + 1,
                    actor: u32::from(wire_id(source)),
                    projectile,
                    energy_bits: release.energy_before.to_bits(),
                });
            }
        }
    }

    pub(super) fn write(mut self, replay: &Path, bytes: &[u8]) {
        if self.shots.is_empty() {
            return;
        }
        self.live_sha256 = format!("{:x}", Sha256::digest(bytes));
        let file = std::fs::File::create(replay.with_file_name("lyra-energy.json")).unwrap();
        serde_json::to_writer(file, &self).unwrap();
    }
}

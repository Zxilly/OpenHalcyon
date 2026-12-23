//! Resolve explicit and assisted actor selections against live simulation
//! state. Only a declared and visible ARAL actor may supply a client aim.
//! Player-supplied ground coordinates bypass actor selection entirely.
use super::{CastTarget, CatalogInputKind, Position, Room, wire_id};
use crate::replication::slots::tower_aggro;
use halcyon_sim::{AbilitySlot, ActorView, World};
use std::collections::HashSet;

pub(super) struct CastTargets<'a> {
    pub(super) world: &'a World,
    pub(super) caster: ActorView<'a>,
    scene: Option<(&'a tower_aggro::View, &'a HashSet<u32>)>,
}

impl<'a> CastTargets<'a> {
    pub(super) fn new(world: &'a World, caster: ActorView<'a>) -> Self {
        Self {
            world,
            caster,
            scene: None,
        }
    }

    pub(super) fn for_seat(room: &'a Room, seat: usize) -> Self {
        let mut targets = Self::new(&room.world, room.world.entities.view(seat));
        if room.legacy_aral() {
            targets.scene = Some((
                &room.scene_views[seat],
                &room.visible[usize::from(targets.caster.team)],
            ));
        }
        targets
    }

    fn selectable(&self, idx: usize) -> bool {
        let id = self.world.entities[idx].id;
        (id == self.caster.id
            || self
                .scene
                .is_none_or(|(view, visible)| view.knows(id) && visible.contains(&id)))
            && self.world.selectable_cast_target(self.caster.team, idx)
    }

    fn by_wire(&self, target: u32) -> Option<ActorView<'a>> {
        let id = target.checked_sub(u32::from(wire_id(0)))?;
        let idx = self.world.entities.gameplay_index(id)?;
        self.selectable(idx).then(|| self.world.entities.view(idx))
    }

    pub(super) fn nearest(
        &self,
        anchor: Position,
        max_dist: f32,
        team: u8,
        slot: Option<AbilitySlot>,
    ) -> Option<ActorView<'a>> {
        let mut best: Option<(f32, ActorView<'a>)> = None;
        for (idx, actor) in self.world.entities.iter_views().enumerate() {
            if actor.team != team || actor.id == self.caster.id {
                continue;
            }
            let pos = actor.position();
            let distance = (anchor.x - pos.x).hypot(anchor.y - pos.y);
            if distance <= max_dist
                && best.is_none_or(|(d, previous)| (distance, actor.id) < (d, previous.id))
                && self.selectable(idx)
                && slot.is_none_or(|slot| {
                    self.world
                        .accepts_cast_actor_kind(self.caster.id, slot, actor.kind)
                })
            {
                best = Some((distance, actor));
            }
        }
        best.map(|(_, actor)| actor)
    }

    pub(super) fn entity(&self, input: CatalogInputKind, target: u32) -> Option<(CastTarget, u32)> {
        if target == u32::MAX {
            return matches!(
                input,
                CatalogInputKind::SelfOnly
                    | CatalogInputKind::AllyOrSelf
                    | CatalogInputKind::PointOrSelf
                    | CatalogInputKind::PointOrTarget
            )
            .then_some((CastTarget::SelfCast, u32::MAX));
        }
        let actor = self.by_wire(target)?;
        let is_caster = actor.id == self.caster.id;
        match input {
            CatalogInputKind::Point => return None,
            CatalogInputKind::SelfOnly if !is_caster => return None,
            CatalogInputKind::AllyOrSelf if actor.team != self.caster.team => return None,
            CatalogInputKind::TargetActor if is_caster => return None,
            _ => {}
        }
        if is_caster {
            Some((CastTarget::SelfCast, u32::MAX))
        } else {
            Some((CastTarget::Entity(actor.id), target))
        }
    }

    pub(super) fn quick_point(&self, target: u32) -> Option<Position> {
        if target != u32::MAX {
            return Some(self.by_wire(target)?.position());
        }
        let caster = self.caster.position();
        if let Some(enemy) = self.nearest(caster, 14., 1 - self.caster.team, None) {
            return Some(enemy.position());
        }
        let dir = if self.caster.team == 0 { 2. } else { -2. };
        Some(Position {
            x: caster.x + dir,
            y: caster.y,
        })
    }
}

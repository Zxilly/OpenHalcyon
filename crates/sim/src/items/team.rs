//! ARAL allies receive a separate item effect after the owner's activation.
//! Instance allocation is checked before spending the item cooldown.
use super::actives::ItemTarget;
use crate::{Event, HeldItem, ItemEvent, Kind, Room, TeamItemEffect};

impl Room<'_> {
    /// Returns the first effect ID after the owner's reveal. Other modes
    /// retain the generic activation and their existing projections.
    pub(super) fn team_item(
        &mut self,
        actor: u32,
        held: HeldItem,
        target: ItemTarget,
        cooldown_ticks: u64,
        recipients: usize,
    ) -> Result<Option<u32>, &'static str> {
        let reveal = if self.is_aral_lane() {
            if target != ItemTarget::SelfCast {
                return Err("team item requires self activation");
            }
            let count = u32::try_from(recipients).map_err(|_| "too many item targets")?;
            let id = self.state.next_id;
            self.state.next_id = id
                .checked_add(1)
                .and_then(|base| base.checked_add(count))
                .ok_or("item effect ID exhausted")?;
            Some(id)
        } else {
            None
        };
        self.state.pending_item_events.push(
            ItemEvent::ItemActivated {
                actor,
                instance: held.instance,
                kind: held.kind,
                target,
                cooldown_ticks,
            }
            .into(),
        );
        if let Some(instance) = reveal {
            self.state.pending_item_events.push(
                ItemEvent::TeamEffect {
                    source: actor,
                    target: actor,
                    item: held.instance,
                    instance,
                    effect: TeamItemEffect::Reveal,
                }
                .into(),
            );
        }
        Ok(reveal.map(|id| id + 1))
    }

    pub(super) fn start_fountain_effect(
        &mut self,
        index: usize,
        source: u32,
        item: u32,
        duration_ticks: u64,
        events: &mut Vec<Event>,
    ) {
        let instance = self.state.next_id;
        let Some(next) = instance.checked_add(1) else {
            return;
        };
        self.state.next_id = next;
        events.push(
            ItemEvent::TeamEffect {
                source,
                target: self.entities[index].id,
                item,
                instance,
                effect: TeamItemEffect::Fountain { duration_ticks },
            }
            .into(),
        );
    }

    pub fn aral_atlas(&self, actor: u32) -> Option<ItemEvent> {
        let rt = self.entities.item_runtime(self.index(actor)?)?;
        let (source, instance) = rt.atlas_effect?;
        (rt.atlas_debuff_until > self.state.tick).then(|| ItemEvent::AtlasApplied {
            source,
            target: actor,
            instance,
            duration_ticks: rt.atlas_debuff_until - self.state.tick,
            speed: rt.atlas_as_slow,
            weapon: rt.atlas_wp_reduction,
        })
    }

    pub(super) fn war_treads_targets(&self, caster: usize, range: f32) -> Vec<usize> {
        let center = self.entities.position(caster);
        let team = self.entities[caster].team;
        // ARAL 00 #78338..44 has five lane units followed by two heroes.
        // ARAL 04 #94358..64 also has two lane units ahead of the heroes.
        (0..self.entities.len())
            .rev()
            .filter(|&i| {
                let e = &self.entities[i];
                matches!(e.kind, Kind::Hero | Kind::Minion)
                    && e.team == team
                    && self.entities.hp(i) > 0.
                    && self.entities.position(i).dist(center) <= range
            })
            .collect()
    }

    pub(super) fn war_treads_cameras(&self, caster: usize, range: f32) -> Vec<u32> {
        if !self.is_aral_lane() {
            return Vec::new();
        }
        let center = self.entities.position(caster);
        let team = self.entities[caster].team;
        self.vision_devices()
            .filter(|cam| {
                cam.kind == crate::VisionDeviceKind::ScoutCam
                    && cam.team == team
                    && cam.cam_health(self.state.tick) > 0.
                    && cam.point.dist(center) <= range
            })
            .map(|cam| cam.id)
            .collect()
    }
}

//! A tether can still be queued for its next pulse when the target dies,
//! goes out of range, or loses the mark. Commands must see the current link.
use super::{KitEffect, KitEffectKind};
use crate::Room;

impl Room<'_> {
    pub(super) fn tether_recipient(
        &self,
        owner: u32,
        target: u32,
        required_mark: Option<u8>,
        end_tick: u64,
    ) -> Option<usize> {
        let victim = self.index(target)?;
        (self.tick < end_tick
            && self.entities.hp(victim) > 0.
            && required_mark
                .is_none_or(|mark| self.active_mark_stacks(victim, mark, Some(owner)) > 0))
        .then_some(victim)
    }

    /// This read-only query never fires break damage or consumes the mark.
    /// The effect's own update still owns those side effects.
    pub(crate) fn tethered_targets(
        &self,
        caster: usize,
        mark: u8,
    ) -> impl Iterator<Item = usize> + '_ {
        let owner = self.entities[caster].id;
        self.entities
            .spells::<KitEffect>()
            .filter_map(move |effect| {
                let KitEffectKind::Tether {
                    required_mark,
                    target_id,
                    anchor_pos,
                    break_range,
                    anchor_follows_caster,
                    end_tick,
                    ..
                } = effect.kind
                else {
                    return None;
                };
                if effect.owner_id != owner || required_mark != Some(mark) {
                    return None;
                }
                let victim = self.tether_recipient(owner, target_id, required_mark, end_tick)?;
                let anchor = if anchor_follows_caster {
                    self.entities.position(caster)
                } else {
                    anchor_pos
                };
                (self.entities.position(victim).dist(anchor) <= break_range).then_some(victim)
            })
    }
}

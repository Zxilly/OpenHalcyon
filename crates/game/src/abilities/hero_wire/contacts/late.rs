//! The second pass for effects that cross a frame phase or depend on
//! actual delivery. No offsets survive the current tick.
use super::super::{AbilityTickFrames, reveal};

/// Edits that depend on what actually reached a particular connection.
/// The anchor is an instance allocated during this cast, never a search by
/// opcode, actor or damage amount.
pub(in crate::abilities::hero_wire) enum Anchor {
    Before(u32),
    After(u32),
}

pub(in crate::abilities::hero_wire) enum Edit<'a> {
    Cue(&'a reveal::Hit),
    Cast {
        hit: crate::replication::impact::Delivered,
        anchor: Anchor,
    },
}

impl Edit<'_> {
    fn position(&self) -> (usize, usize) {
        match self {
            Self::Cue(hit) => (hit.offset, hit.len),
            Self::Cast { hit, .. } => (hit.offset, 1),
        }
    }

    fn apply(self, frame: &mut crate::replication::SeatTickFrame) {
        match self {
            Self::Cue(hit) => hit.place(frame),
            Self::Cast { hit, anchor } => {
                use halcyon_protocol::{Fields, Opcode};
                let (instance, after) = match anchor {
                    Anchor::Before(id) => (id, false),
                    Anchor::After(id) => (id, true),
                };
                let cast = &mut frame.phase3_cast_launch;
                let impacts = &mut frame.phase4_impacts_health;
                if let Some(index)=cast.iter().position(|m| m.is(Opcode::ApplyBuffCompact)
                    && matches!(m.fields(),Ok(Fields::BuffApplication(app)) if app.prefix.instance==instance))
                    && impacts.get(hit.offset).is_some_and(|m|m.is(Opcode::HealthImpact))
                {
                    let at=index+usize::from(after);
                    let first=crate::replication::rise_map::contact_start(impacts,hit.first,hit.target);
                    cast.splice(at..at,impacts.drain(first..=hit.offset));
                }
            }
        }
    }
}

impl AbilityTickFrames {
    /// Inserts, removals and changes of phase share the original offsets.
    /// Apply them in reverse order. An earlier change then cannot invalidate
    /// a later one. A zero-length cue precedes the hit at the same position.
    pub(crate) fn place_contacts(
        &self,
        aral: bool,
        frames: &mut [crate::replication::SeatTickFrame],
    ) {
        if self.rise_hits.is_empty() && self.shimmer.is_empty() {
            return;
        }
        let mut edits = Vec::new();
        for (seat, frame) in frames.iter_mut().enumerate() {
            edits.extend(
                self.rise_hits
                    .iter()
                    .filter(|h| h.seat == seat)
                    .map(Edit::Cue),
            );
            for adjustment in &self.shimmer {
                adjustment.schedule(frame, &mut edits);
            }
            edits.sort_by_key(Edit::position);
            for edit in edits.drain(..).rev() {
                let pos = edit.position().0;
                let before_len = frame.phase4_impacts_health.len();
                edit.apply(frame);
                let after_len = frame.phase4_impacts_health.len();
                if before_len != after_len {
                    for (_, split) in &mut frame.shimmer_attach_splits {
                        if pos < *split {
                            if after_len > before_len {
                                *split += after_len - before_len;
                            } else {
                                *split = split.saturating_sub(before_len - after_len);
                            }
                        }
                    }
                }
            }
            for adjustment in &self.shimmer {
                adjustment.defer_after_earlier_damage(frame);
            }
        }
        if aral && self.rise_hits.iter().any(|h| h.current) {
            for frame in frames {
                crate::modes::aral::attack_items::place_current_markers(
                    &mut frame.phase4_impacts_health,
                );
            }
        }
    }
}

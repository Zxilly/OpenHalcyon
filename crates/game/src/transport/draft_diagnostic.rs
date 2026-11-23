use crate::host::admin_views::{
    DraftDeliveryStage, DraftFingerprint, DraftFrameFingerprint, DraftRosterFingerprint,
    DraftSlotFingerprint,
};
use halcyon_protocol::{DraftRosterBody, Fields, Message, Opcode};
use sha2::{Digest, Sha256};
use std::borrow::Cow;

#[derive(Default)]
pub(super) struct DraftDeliveries {
    seen: [bool; 5],
}

impl DraftDeliveries {
    pub(super) fn observe(&mut self, messages: &[Message]) -> Option<DraftDeliveryStage> {
        let stage = messages
            .iter()
            .find_map(|message| match message.known_opcode() {
                Some(Opcode::MatchSettings) => Some(DraftDeliveryStage::Setup),
                Some(Opcode::DraftRefreshRequest) => Some(DraftDeliveryStage::Refresh),
                Some(Opcode::DraftReadyControl) => Some(DraftDeliveryStage::Ready),
                Some(Opcode::DraftSelectHero) => Some(DraftDeliveryStage::Selection),
                _ => None,
            })
            .or_else(|| {
                matches!(messages, [message] if message.is(Opcode::DraftRosterFull))
                    .then_some(DraftDeliveryStage::Countdown)
            })?;
        let seen = &mut self.seen[stage as usize];
        (!std::mem::replace(seen, true)).then_some(stage)
    }
}

pub(super) fn fingerprint(messages: &[Message]) -> DraftFingerprint {
    let mut batch_digest = Sha256::new();
    let mut frames = Vec::new();
    let mut roster = None;
    for (index, message) in messages.iter().enumerate() {
        let normalized = normalized_body(message, &mut roster);
        batch_digest.update(message.opcode.to_be_bytes());
        batch_digest.update((message.body.len() as u64).to_be_bytes());
        batch_digest.update([u8::from(normalized.is_some())]);
        if let Some(body) = &normalized {
            batch_digest.update(body);
        }
        if !message.is(Opcode::DraftCatalogEntry) {
            frames.push(DraftFrameFingerprint {
                index,
                opcode: message.opcode.into(),
                body_bytes: message.body.len(),
                normalized_sha256: normalized.map(|body| format!("{:x}", Sha256::digest(body))),
            });
        }
    }
    DraftFingerprint {
        normalized_sha256: format!("{:x}", batch_digest.finalize()),
        frames,
        roster,
    }
}

fn normalized_body<'a>(
    message: &'a Message,
    observed_roster: &mut Option<DraftRosterFingerprint>,
) -> Option<Cow<'a, [u8]>> {
    match message.known_opcode()? {
        // These server-generated frames contain only static gameplay data or result metadata.
        Opcode::MatchSettings
        | Opcode::DraftModeAnnouncement
        | Opcode::DraftCatalogEntry
        | Opcode::EndMatch => Some(Cow::Borrowed(&message.body)),
        // Echoes are included only for the typed fixed-width selector or control form.
        Opcode::DraftSelectHero => matches!(message.fields().ok()?, Fields::HeroSelection { .. })
            .then_some(Cow::Borrowed(&message.body)),
        Opcode::DraftRefreshRequest | Opcode::DraftReadyControl => {
            matches!(message.body.as_slice(), [_, 0, 0, 0, 0, 0])
                .then_some(Cow::Borrowed(&message.body))
        }
        Opcode::DraftRosterFull => {
            let mut roster = DraftRosterBody::read_body(&message.body).ok()?;
            *observed_roster = Some(DraftRosterFingerprint {
                remaining_seconds: roster.remaining_seconds,
                allotted_seconds: roster.allotted_seconds,
                slots: roster
                    .slots
                    .iter()
                    .filter(|slot| slot.occupied != 0)
                    .map(|slot| DraftSlotFingerprint {
                        slot: slot.slot,
                        team: slot.team,
                        template: slot.template,
                        skin: slot.skin,
                        selected: slot.selected,
                        locked: slot.locked,
                    })
                    .collect(),
            });
            roster.remaining_seconds = 0.0;
            roster.allotted_seconds = 0.0;
            for slot in &mut roster.slots {
                slot.prefix_0 = [0; 8];
                slot.display_name = Default::default();
                slot.club_tag = Default::default();
                slot.guild_tag = Default::default();
                slot.identity = Default::default();
                slot.reserved_141 = [0; 20];
            }
            roster.trailer = [0; 8];
            roster.padding = roster.padding.map(|_| [0; 6]);
            Some(Cow::Owned(roster.encode_full().body))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use halcyon_protocol::DraftSlotBody;

    #[test]
    fn fingerprints_compare_draft_frames_without_identity_or_countdown() {
        let mut slots = std::array::from_fn(|index| DraftSlotBody::empty(index as u8));
        slots[0].occupied = 1;
        slots[0].team = 1;
        slots[0].identity = halcyon_protocol::FixedAscii::from_str_trunc("private-player-one");
        slots[0].display_name = halcyon_protocol::FixedAscii::from_str_trunc("private-display-one");
        let first = DraftRosterBody::full(299.5, 300.0, slots).encode_full();
        slots[0].identity = halcyon_protocol::FixedAscii::from_str_trunc("private-player-two");
        slots[0].display_name = halcyon_protocol::FixedAscii::from_str_trunc("private-display-two");
        let rejoin = DraftRosterBody::full(274.5, 300.0, slots).encode_full();
        let first = fingerprint(&[first]);
        let rejoin = fingerprint(&[rejoin]);
        assert_eq!(first.normalized_sha256, rejoin.normalized_sha256);
        assert_eq!(
            first.frames[0].normalized_sha256,
            rejoin.frames[0].normalized_sha256
        );
        assert_eq!(first.roster.as_ref().unwrap().remaining_seconds, 299.5);
        assert_eq!(rejoin.roster.as_ref().unwrap().remaining_seconds, 274.5);
        assert!(!serde_json::to_string(&first).unwrap().contains("private-"));

        slots[0].template = 268;
        slots[0].selected = 1;
        slots[0].locked = 1;
        let picked = DraftRosterBody::full(274.5, 300.0, slots).encode_full();
        let picked = fingerprint(&[picked]);
        assert_ne!(first.normalized_sha256, picked.normalized_sha256);
        assert_eq!(picked.roster.unwrap().slots[0].locked, 1);
    }
}

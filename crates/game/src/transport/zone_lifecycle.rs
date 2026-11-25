use crate::{Batch, Message, Opcode};
use halcyon_protocol::ZoneAction;
use std::collections::HashSet;

/// Keep the zone registrations of one outgoing scene stream. Projection runs
/// in its ordered writer, after viewer filtering. If encoding or writing fails,
/// that writer and its registrations are discarded together.
#[derive(Default)]
pub(super) struct ZoneLifecycle {
    known: HashSet<u32>,
}

impl ZoneLifecycle {
    fn allows(&mut self, message: &Message) -> bool {
        if !matches!(
            message.known_opcode(),
            Some(
                Opcode::CreateZoneOfControl
                    | Opcode::CreateRectZoneOfControl
                    | Opcode::DestroyZoneOfControl
            )
        ) {
            return true;
        }
        match message.zone_action() {
            Some(ZoneAction::Create { id, .. } | ZoneAction::Rectangle { id, .. }) => {
                self.known.insert(id)
            }
            Some(ZoneAction::Destroy { id, .. }) => self.known.remove(&id),
            None => false,
        }
    }

    pub(super) fn messages<'a>(
        &'a mut self,
        messages: &'a [Message],
    ) -> impl Iterator<Item = &'a Message> {
        messages.iter().filter(|message| self.allows(message))
    }

    /// Allocate only when the destination needs a different batch. Common
    /// deliveries retain the shared ciphertext cache.
    pub(super) fn project_delivery(&mut self, messages: &[Message]) -> Option<Batch> {
        let mut projected = None;
        for (index, message) in messages.iter().enumerate() {
            if self.allows(message) {
                if let Some(batch) = &mut projected {
                    Vec::push(batch, message.clone());
                }
            } else {
                projected.get_or_insert_with(|| messages[..index].to_vec());
            }
        }
        projected
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn circle(id: u32) -> Message {
        ZoneAction::Create {
            id,
            source: 1501,
            anchor: 1501,
            parameters: [5.5_f32.to_bits(), (-1.0_f32).to_bits(), 0.0_f32.to_bits()],
            flag: 1,
            suffix: &[],
        }
        .to_message()
        .unwrap()
    }

    fn rectangle(id: u32) -> Message {
        ZoneAction::Rectangle {
            id,
            owner: 1501,
            p0_xz_bits: [1.0_f32.to_bits(), 2.0_f32.to_bits()],
            p1_xz_bits: [3.0_f32.to_bits(), 4.0_f32.to_bits()],
            suffix: &[],
        }
        .to_message()
        .unwrap()
    }

    fn end(id: u32) -> Message {
        ZoneAction::Destroy { id, suffix: &[] }
            .to_message()
            .unwrap()
    }

    #[test]
    fn only_streams_that_saw_creation_receive_teardown() {
        let mut caster = ZoneLifecycle::default();
        let mut enemy = ZoneLifecycle::default();
        let mut observer = ZoneLifecycle::default();
        let id = 20_100;
        // The enemy never sees the cast. Its later vision changes cannot
        // introduce a registration in its already-running connection.
        assert!(caster.project_delivery(&[circle(id)]).is_none());
        assert_eq!(observer.messages(&[circle(id)]).count(), 1);

        let mut reconnected = ZoneLifecycle::default();
        let ended = [end(id), end(id)];
        assert_eq!(caster.project_delivery(&ended).unwrap(), ended[..1]);
        assert_eq!(observer.messages(&ended).count(), 1);
        assert!(enemy.project_delivery(&ended).unwrap().is_empty());
        assert!(reconnected.project_delivery(&ended).unwrap().is_empty());
    }

    #[test]
    fn mixed_batches_preserve_order_and_reconnect_can_create_its_own_zones() {
        let mut fresh = ZoneLifecycle::default();
        let id = 20_240;
        let unrelated = Message::position(1501, 3.0, 8.0);
        let batch = [
            unrelated.clone(),
            rectangle(id),
            unrelated.clone(),
            rectangle(id),
            end(id),
            unrelated,
        ];
        assert_eq!(
            fresh.project_delivery(&batch).unwrap(),
            [0, 1, 2, 4, 5].map(|index| batch[index].clone())
        );
        assert_eq!(fresh.messages(&[rectangle(id), end(id)]).count(), 2);
    }
}

//! A compact 701 accompanies heavy impact even with zero bonus HP.
//! Its one-second lifetime is independent of other heroes' movement slows.
use super::{Message, TICK_HZ, TargetedDelivery, wire_id};
use halcyon_protocol::{BuffApplication, BuffDefinition, BuffPrefix};

#[derive(Debug, Clone, Copy)]
pub(super) struct Marker {
    pub source: u32,
    pub target: u32,
    pub movement_instance: Option<u32>,
    pub wire_instance: u32,
    pub expires: u64,
}

impl Marker {
    pub fn delivery(self) -> TargetedDelivery {
        TargetedDelivery::VisibleTo {
            source: self.target,
            target: Some(self.source),
        }
    }

    pub fn application(self, tick: u64, live: bool) -> Message {
        let mut prefix = BuffPrefix::timed_self(
            u32::from(wire_id(self.target)),
            self.wire_instance,
            BuffDefinition::LyraHeavyAttackSlow,
            self.expires.saturating_sub(tick) as f32 / TICK_HZ as f32,
        );
        prefix.source = u32::from(wire_id(self.source));
        // ff8a37e1 record 8011 carries six padding bytes.
        BuffApplication {
            prefix,
            extras: None,
            suffix: if live { &[0; 6] } else { &[] },
        }
        .to_message()
        .expect("Lyra heavy attack slow")
    }
}

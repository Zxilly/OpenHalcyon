//! Event positioning for one impact. Child contacts borrow the existing
//! prefix and append their own suffix. A rejected contact has no anchor,
//! even when an earlier hit has the very same source and target.
use super::{Contact, Receipt};
use crate::{CombatEvent, Event};

/// A kit callback can run after several synchronous responders. Only
/// immediate effects from that callback belong beside the primary hit.
#[derive(Default)]
pub(crate) struct AfterImpact(Option<usize>);

impl AfterImpact {
    pub(crate) fn emit(&mut self, events: &mut Vec<Event>, event: impl Into<Event>) {
        if let Some(at) = &mut self.0 {
            events.insert(*at, event.into());
            *at += 1;
        } else {
            events.push(event.into());
        }
    }
}

pub(crate) struct ImpactSpan<'e> {
    events: &'e mut Vec<Event>,
    pub(super) admitted: bool,
    opened_target: Option<u32>,
    damage: Option<usize>,
    opening_component: Option<usize>,
    adjacent_prefix: bool,
    feedback_count: usize,
    after: usize,
    pub(super) strike: Option<super::StrikeContact>,
    pub(super) lethal: Option<Box<Receipt>>,
}

impl<'e> ImpactSpan<'e> {
    pub(crate) fn new(events: &'e mut Vec<Event>) -> Self {
        Self {
            events,
            admitted: false,
            opened_target: None,
            damage: None,
            opening_component: None,
            adjacent_prefix: false,
            feedback_count: 0,
            after: 0,
            strike: None,
            lethal: None,
        }
    }

    pub(super) fn begin_component(&mut self) {
        self.opening_component = Some(self.events.len());
    }

    // 8454884c #16434..37 and #17723..26. The last-hit number heads
    // the whole attack. Keep actual HP credits at their settlement point,
    // including a vamp that may already have reached the health cap.
    pub(super) fn order_last_hit(&mut self, start: usize) {
        if let Some(at) = self.opening_component
            && matches!(
                self.events.get(start),
                Some(Event::Item(crate::ItemEvent::EquipmentHeal {
                    kind: crate::EquipmentHeal::LastHit,
                    ..
                }))
            )
        {
            self.events[at..=start].rotate_right(1);
        }
    }

    /// Bind both ends to this activation. A synchronous child hit owns a
    /// different span and cannot close or inherit its parent's window.
    pub(super) fn open(&mut self, contact: &Contact, target: u32, revealed_to: Option<u8>) {
        debug_assert!(self.opened_target.is_none());
        self.opened_target = Some(target);
        self.events.push(
            CombatEvent::ContactOpened {
                source: contact.src,
                target,
                effect: contact.effect,
                revealed_to,
            }
            .into(),
        );
    }

    pub(super) fn close(&mut self, contact: &Contact) {
        if let Some(target) = self.opened_target.take() {
            self.events.push(
                CombatEvent::ContactClosed {
                    source: contact.src,
                    target,
                    effect: contact.effect,
                }
                .into(),
            );
        }
    }

    /// Keep an optional final prefix adjacent to the impact even when
    /// later responders insert effects ahead of this contact.
    pub(super) fn record(&mut self, hit: &Receipt, prefix: Option<Event>) {
        debug_assert!(self.damage.is_none());
        if let Some(crate::combat::shot::Part::Strike(contact)) = hit.contact.shot {
            self.strike = Some(contact);
        }
        self.adjacent_prefix = prefix.is_some();
        self.events.extend(prefix);
        self.damage = Some(self.events.len());
        self.events.push(
            CombatEvent::Damage {
                projectile: hit.projectile,
                effect: hit.contact.effect,
                presentation: Some(hit.presentation),
                source: hit.contact.src,
                target: hit.target,
                amount: hit.hp_loss,
                hp: hit.hp_after,
            }
            .into(),
        );
        self.after = self.events.len();
    }

    /// Aftershock's cooldown precedes even the optional Alternating Current
    /// component emitted by the same attack before this contact.
    pub(crate) fn before_action(&mut self, start: usize, event: impl Into<Event>) {
        if let Some(index) = &mut self.damage {
            debug_assert!(start <= *index - usize::from(self.adjacent_prefix));
            *index += 1;
            self.after += 1;
        }
        self.events.insert(start, event.into());
    }

    pub(crate) fn has_impact(&self) -> bool {
        self.damage.is_some()
    }

    /// A shield may prevent the health event while leaving the contact
    /// eligible for a later control pass. A rejected target never is.
    pub(crate) fn admitted(&self) -> bool {
        self.admitted
    }

    /// Rules may only know whether to announce a cooldown after HP loss
    /// has been measured. Preserve registration order on either side.
    pub(crate) fn before(&mut self, event: impl Into<Event>) {
        if let Some(index) = &mut self.damage {
            self.events
                .insert(*index - usize::from(self.adjacent_prefix), event.into());
            *index += 1;
            self.after += 1;
        } else {
            self.events.push(event.into());
        }
    }

    fn callback_start(&self) -> Option<usize> {
        self.damage.map(|at| at + 1 + self.feedback_count)
    }

    /// Immediate target feedback precedes the attacker's reward. Count it
    /// relative to this hit so earlier cooldown inserts move both together.
    pub(crate) fn target_feedback(&mut self, event: impl Into<Event>) {
        if let Some(at) = self.callback_start() {
            self.events.insert(at, event.into());
            self.feedback_count += 1;
            self.after += 1;
        } else {
            self.events.push(event.into());
        }
    }

    pub(crate) fn after(&mut self, event: impl Into<Event>) {
        if self.has_impact() {
            self.events.insert(self.after, event.into());
            self.after += 1;
        } else {
            self.events.push(event.into());
        }
    }

    /// Position immediate rewards after contact feedback and before item
    /// effects. Ordinary kit events append.
    pub(crate) fn into_callback(self) -> (&'e mut Vec<Event>, AfterImpact) {
        let cursor = AfterImpact(self.callback_start());
        (self.events, cursor)
    }

    /// Adapt existing synchronous callbacks. They must append their own
    /// events. The earlier prefix is needed for same-tick bounty pricing.
    pub(crate) fn tail(&mut self) -> &mut Vec<Event> {
        self.events
    }
}

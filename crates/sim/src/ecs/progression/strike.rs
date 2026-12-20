//! A confirmed ARAL minion strike can contain a weapon hit, an item
//! component and a crystal hit. The first lethal receipt owns the death.
//! Keep it on the current call path until the kit finishes its effects.
use super::{AttackDamage, Contact, ImpactSpan, Receipt};
use crate::combat::shot::Part;
use crate::{DamageOrigin, DamageSchool, Event, ImpactEffect, Kind, Room};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy)]
pub(crate) struct StrikeContact {
    source: u32,
    target: usize,
    pub(super) opening_hp: f32,
}

impl StrikeContact {
    fn matches(self, source: u32, target: usize) -> bool {
        (self.source, self.target) == (source, target)
    }
}

enum Phase {
    Opening(DamageSchool, DamageSchool),
    Single(DamageSchool),
    Closed,
}

/// Match a specific component of this action. A sweep can close on a
/// weapon/crystal pair or on one independent attack on each victim.
#[derive(Clone, Copy)]
pub(crate) enum Components {
    WeaponThenCrystal,
    CrystalThenWeapon,
    Single(DamageSchool),
}

impl Components {
    fn start(self) -> Phase {
        use DamageSchool::{Crystal, Weapon};
        match self {
            Self::WeaponThenCrystal => Phase::Opening(Weapon, Crystal),
            Self::CrystalThenWeapon => Phase::Opening(Crystal, Weapon),
            Self::Single(school) => Phase::Single(school),
        }
    }
}

pub(crate) struct CommittedStrike {
    contact: StrikeContact,
    closing: ImpactEffect,
    phase: Phase,
    lethal: Option<Box<Receipt>>,
}

/// A sweep and a projectile have different end boundaries. Keep only the
/// receipts that still own a defeat, on the current action's call stack.
/// ARAL 00 #66670..71, #66693 and #66704 place both fatalities after the
/// projectile has ended. A nested flight must settle its own victims.
#[must_use = "finish the action's pending defeats before advancing another effect"]
#[derive(Default)]
pub(crate) struct PendingDefeats(Vec<CommittedStrike>);

impl PendingDefeats {
    /// Native fields sample their caster's power and pierce at release.
    /// Use their already mitigated amount and defer only a lane minion's
    /// defeat until the field finishes its current pass (#92234..89).
    pub(crate) fn native_hit(
        &mut self,
        room: &mut Room<'_>,
        caster: usize,
        target: usize,
        amount: f32,
        (school, effect): (DamageSchool, ImpactEffect),
        events: &mut Vec<Event>,
    ) {
        let source = room.entities[caster].id;
        let team = room.entities[caster].team;
        let mut attack = AttackDamage::from((school, effect));
        let mut strike = CommittedStrike::begin(room, caster, target, effect)
            .map(|hit| hit.components(Components::Single(school)));
        if let Some(hit) = &mut strike {
            let prior = hit.attach(source, target, &mut attack);
            debug_assert!(prior.is_none());
        }
        let mut span = room.hurt_with_critical(source, team, target, amount, attack, events);
        if let Some(hit) = &mut strike {
            hit.capture(&mut span);
        }
        self.capture(strike);
    }

    pub(crate) fn pending_for(&self, source: u32, target: usize) -> bool {
        self.0.iter().any(|hit| hit.pending_for(source, target))
    }

    pub(crate) fn capture(&mut self, strike: Option<CommittedStrike>) {
        if let Some(hit) = strike.filter(CommittedStrike::is_lethal) {
            self.0.push(hit);
        }
    }

    pub(crate) fn strikes(&self) -> &[CommittedStrike] {
        &self.0
    }

    pub(crate) fn finish(self, room: &mut Room<'_>, events: &mut Vec<Event>) {
        for hit in self.0 {
            hit.finish(room, events);
        }
    }
}

impl CommittedStrike {
    pub(crate) fn begin(
        room: &Room<'_>,
        caster: usize,
        target: usize,
        closing: ImpactEffect,
    ) -> Option<Self> {
        let actor = &room.entities[caster];
        let victim = &room.entities[target];
        let opening_hp = room.entities.hp(target);
        (room.is_aral_lane()
            && victim.kind == Kind::Minion
            && victim.owner.is_none()
            && halcyon_data::EntityTemplate::from_raw(victim.type_id)
                .is_some_and(halcyon_data::EntityTemplate::is_aral_lane_minion)
            && actor.team != victim.team
            && opening_hp > 0.)
            .then_some(Self {
                contact: StrikeContact {
                    source: actor.id,
                    target,
                    opening_hp,
                },
                closing,
                phase: Components::WeaponThenCrystal.start(),
                lethal: None,
            })
    }

    pub(crate) fn components(mut self, components: Components) -> Self {
        self.phase = components.start();
        self
    }

    /// Only the matching opening school and declared follow-up participate.
    /// An unrelated ability or nested callback keeps its ordinary gate.
    pub(crate) fn attach(
        &mut self,
        source: u32,
        target: usize,
        attack: &mut AttackDamage,
    ) -> Option<&Receipt> {
        if !self.contact.matches(source, target) {
            return None;
        }
        self.phase = match (&self.phase, attack.school) {
            (Phase::Single(school), actual)
                if *school == actual && attack.effect == self.closing =>
            {
                Phase::Closed
            }
            (Phase::Opening(first, last), actual) if *first == actual => Phase::Single(*last),
            _ => return None,
        };
        attack.shot = Some(Part::Strike(self.contact));
        self.lethal.as_deref()
    }

    pub(crate) fn capture(&mut self, span: &mut ImpactSpan<'_>) {
        if let Some(hit) = span.lethal.take() {
            debug_assert!(
                self.contact
                    .matches(hit.contact.src, hit.contact.target_idx)
            );
            debug_assert!(self.lethal.is_none());
            self.lethal = Some(hit);
        }
    }

    pub(crate) fn is_lethal(&self) -> bool {
        self.lethal.is_some()
    }

    /// Zero HP during a committed hit does not retire the victim until
    /// its defeat is settled. Only this source and target share that scope.
    pub(crate) fn pending_for(&self, source: u32, target: usize) -> bool {
        self.is_lethal() && self.contact.matches(source, target)
    }

    pub(crate) fn finish(self, room: &mut Room<'_>, events: &mut Vec<Event>) {
        if let Some(hit) = self.lethal {
            room.settle_lethal(&hit, &mut ImpactSpan::new(events));
        }
    }
}

impl Room<'_> {
    /// ARAL 04 #69947..53. Stormcrown can take the last HP before the
    /// crystal bonus. All three components use the strike's opening cap.
    pub(crate) fn hurt_attached_item(
        &mut self,
        src: u32,
        team: u8,
        target: usize,
        amount: f32,
        (school, effect): (DamageSchool, ImpactEffect),
        parent: &mut ImpactSpan<'_>,
    ) {
        let mut attack = AttackDamage::from((school, effect));
        if let Some(contact) = parent.strike.filter(|c| c.matches(src, target)) {
            attack.shot = Some(Part::Strike(contact));
        }
        let hit = Contact::new(src, team, target, amount, DamageOrigin::ItemProc, attack);
        let mut child = self.hurt_with_origin(hit, parent.tail());
        if let Some(lethal) = child.lethal.take() {
            debug_assert!(parent.lethal.is_none());
            parent.lethal = Some(lethal);
        }
    }
}

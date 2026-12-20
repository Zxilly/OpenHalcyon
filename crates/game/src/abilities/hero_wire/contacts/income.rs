//! All 40 ARAL receive batches with a full income pair and same-source
//! damage at a projectile stop place the pair before the contact. The
//! 50 fractional payments accompanying a spear stop also precede 966.
//! ARAL 00 #50486..50568 and 07 #15527..59 show both in the same batch.
use super::{CombatEvent, Event, World};
use halcyon_sim::{LifecycleEvent, ProgressionEvent as Progress, RewardSource, SecondaryOrigin};

#[cfg(test)]
mod tests;

/// Both lists refer to the original tick. Debit pairing, movement, team
/// filtering and pending projections continue to use those same indices.
#[derive(Default)]
pub(super) struct Schedule {
    pub(super) before: usize,
    pub(super) secondary: Vec<usize>,
    pub(super) payments: Vec<usize>,
}

impl Schedule {
    pub(super) fn for_contacts(world: &World, events: &[Event], before: usize) -> Self {
        let mut schedule = Self {
            before,
            ..Self::default()
        };
        let mut next = before + 1;
        while next < events.len() {
            let mut first = next;
            next += 1;
            let Event::Progression(ref transfer) = events[first] else {
                continue;
            };
            // 08 #21284..93. Only natural stamina or focus goes first.
            // An on-hit award can have the very same actor and operand.
            let id = match *transfer {
                Progress::SecondaryResource {
                    origin: SecondaryOrigin::Regeneration,
                    ..
                } => {
                    schedule.secondary.push(first);
                    continue;
                }
                Progress::GoldAward {
                    id,
                    reward: RewardSource::PeriodicIncome,
                    ..
                }
                | Progress::XpGain {
                    id,
                    reward: RewardSource::PeriodicIncome,
                    ..
                }
                | Progress::PassiveIncomePulse { id, .. } => id,
                _ => continue,
            };
            // 04 #8402..06 and 00 #12136..40. Preserve the actor's
            // natural HP, gold, XP, energy and level. Independent refills
            // such as an Ace and kill rewards keep their own positions.
            if matches!(transfer, Progress::GoldAward { .. }) {
                if !matches!(events.get(next), Some(Event::Progression(Progress::XpGain {
                    id: hero, reward: RewardSource::PeriodicIncome, ..
                })) if *hero == id)
                {
                    schedule.payments.push(first);
                    continue;
                }
                next += 1;
            }
            if matches!(events.get(next),
                Some(Event::Progression(Progress::EnergyRestored { id: hero, .. })) if *hero == id)
            {
                next += 1;
            }
            let levels = next;
            while matches!(events.get(next),
                Some(Event::Progression(Progress::Level { id: hero, .. })) if *hero == id)
            {
                next += 1;
            }
            let crossed = &events[before..first];
            // An ARAL level scales current health. Do not move the
            // level or its payment across a change to the old pool.
            if next != levels && crossed.iter().any(|event| {
                matches!(event,
                    Event::Combat(CombatEvent::Damage { target, .. } | CombatEvent::Heal { target, .. })
                        if *target == id
                ) || matches!(event, Event::Progression(Progress::XpGain { id: hero, .. }) if *hero == id)
            }) {
                continue;
            }
            if let Event::Progression(Progress::HealthRegenerated { id: hero, delta }) =
                events[first - 1]
                && hero == id
                && fits_before(world, &events[before..first - 1], id, delta)
            {
                first -= 1;
            }
            schedule.payments.extend(first..next);
        }
        schedule
    }
}

/// A nominal regen operand is applied with a max-HP clamp. If moving
/// it ahead of a hit could consume any of it at the cap, leave only
/// that HP change in place. Damage carries the actual loss and new HP.
fn fits_before(world: &World, events: &[Event], id: u32, delta: f32) -> bool {
    let Some(index) = world.entities.gameplay_index(id) else {
        return false;
    };
    let cap = world.entities.max_hp(index);
    events.iter().all(|event| match *event {
        Event::Combat(CombatEvent::Damage {
            target, amount, hp, ..
        }) if target == id => hp > 0. && hp + amount + delta <= cap,
        Event::Combat(CombatEvent::Heal { target, hp, .. }) if target == id => hp + delta <= cap,
        Event::Lifecycle(
            LifecycleEvent::Death { id: hero, .. } | LifecycleEvent::Respawn { id: hero, .. },
        )
        | Event::Progression(
            Progress::HealthRegenerated { id: hero, .. } | Progress::Level { id: hero, .. },
        ) => hero != id,
        _ => true,
    })
}

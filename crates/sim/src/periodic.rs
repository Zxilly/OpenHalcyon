//! Fixed-interval effects. Deadlines use the room clock. Polling late never
//! shifts subsequent pulses, and refreshing an active effect keeps its phase.
//! A channel with a fixed count over a non-divisible span uses ChannelCadence.
use serde::{Deserialize, Serialize};
use std::num::NonZeroU64;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct Periodic {
    paid_until: u64,
    interval: NonZeroU64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    initial: Option<NonZeroU64>,
    end: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) enum Tail {
    /// Expiry wins ties with the last payment.
    BeforeExpiry,
    /// Pay complete intervals through the inclusive end tick.
    FullOnly,
    /// Also pay elapsed time in the final, incomplete interval.
    Prorate,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Pulse {
    pub tick: u64,
    elapsed: u64,
    interval: NonZeroU64,
}

impl Pulse {
    pub fn scale(self) -> f32 {
        self.elapsed as f32 / self.interval.get() as f32
    }
}

impl Periodic {
    /// First payment is one interval after application. An immediate impact,
    /// if any, belongs to the caller and is independent of this clock.
    pub fn new(start: u64, interval: u64, duration: u64) -> Self {
        Self {
            paid_until: start,
            interval: NonZeroU64::new(interval).expect("a pulse interval must be positive"),
            initial: None,
            end: start.saturating_add(duration),
        }
    }

    /// A distinct first interval still earns one full pulse. It has no
    /// effect on the expiry boundary or subsequent intervals.
    pub fn first_after(mut self, ticks: u64) -> Self {
        let first = NonZeroU64::new(ticks).expect("the first interval must be positive");
        self.initial = (first != self.interval).then_some(first);
        self
    }

    pub fn end(self) -> u64 {
        self.end
    }

    /// Refresh before polling at the boundary to keep a due payment.
    /// After expiry a new application starts its own clock.
    pub fn refresh(&mut self, now: u64, duration: u64) {
        if now > self.end {
            self.paid_until = now;
        }
        self.end = now.saturating_add(duration);
    }

    pub fn next_due(self, tail: Tail) -> Option<u64> {
        let remaining = self.end.saturating_sub(self.paid_until);
        let interval = self.initial.unwrap_or(self.interval).get();
        if remaining > interval || (remaining == interval && tail != Tail::BeforeExpiry) {
            Some(self.paid_until + interval)
        } else if remaining != 0 && tail == Tail::Prorate {
            Some(self.end)
        } else {
            None
        }
    }

    /// Consume one occurrence. Callers that catch up several ticks can drain
    /// all due work and check the target again between payments.
    pub fn take_due(&mut self, now: u64, tail: Tail) -> Option<Pulse> {
        let tick = self.next_due(tail).filter(|&due| due <= now)?;
        let elapsed = tick - self.paid_until;
        self.paid_until = tick;
        Some(Pulse {
            tick,
            elapsed,
            interval: self.initial.take().unwrap_or(self.interval),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_interval_neither_shifts_expiry_nor_discounts_the_first_pulse() {
        let mut clock = Periodic::new(0, 4, 14).first_after(2);
        assert_eq!(clock.take_due(1, Tail::BeforeExpiry), None);
        for tick in [2, 6, 10] {
            let pulse = clock.take_due(14, Tail::BeforeExpiry).unwrap();
            assert_eq!((pulse.tick, pulse.scale()), (tick, 1.));
        }
        assert_eq!(clock.next_due(Tail::BeforeExpiry), None);
        assert_eq!(clock.next_due(Tail::FullOnly), Some(14));
        let mut short = Periodic::new(1, 4, 1).first_after(2);
        assert_eq!(short.take_due(2, Tail::Prorate).unwrap().scale(), 0.5);
    }

    #[test]
    fn phase_survives_refresh_and_exact_expiry_does_not_pay_twice() {
        let mut clock = Periodic::new(20, 10, 30);
        assert_eq!(clock.take_due(29, Tail::Prorate), None);
        assert_eq!(clock.take_due(30, Tail::Prorate).unwrap().tick, 30);
        clock.refresh(38, 60);
        assert_eq!(clock.next_due(Tail::Prorate), Some(40));
        assert_eq!(clock.end(), 98);
        for tick in (40..=90).step_by(10) {
            let pulse = clock.take_due(98, Tail::Prorate).unwrap();
            assert_eq!((pulse.tick, pulse.scale()), (tick, 1.));
        }
        let tail = clock.take_due(98, Tail::Prorate).unwrap();
        assert_eq!((tail.tick, tail.scale()), (98, 0.8));
        assert_eq!(clock.take_due(98, Tail::Prorate), None);
        clock.refresh(100, 60);
        assert_eq!(clock.next_due(Tail::Prorate), Some(110));
        for tick in (110..=160).step_by(10) {
            if tick == 160 {
                clock.refresh(tick, 10);
            }
            let pulse = clock.take_due(tick, Tail::Prorate).unwrap();
            assert_eq!((pulse.tick, pulse.scale()), (tick, 1.));
        }
        assert_eq!(clock.take_due(170, Tail::Prorate).unwrap().scale(), 1.);
        assert_eq!(clock.take_due(170, Tail::Prorate), None);
    }

    #[test]
    fn sparse_polling_preserves_due_ticks_and_never_pays_beyond_the_deadline() {
        for gap in 1..=20 {
            for duration in 0..=81 {
                for tail in [Tail::BeforeExpiry, Tail::FullOnly, Tail::Prorate] {
                    let mut clock = Periodic::new(5, gap, duration);
                    let mut paid = 0;
                    let mut count = 0;
                    while let Some(pulse) = clock.take_due(u64::MAX, tail) {
                        assert!(pulse.elapsed > 0 && pulse.elapsed <= gap);
                        paid += pulse.elapsed;
                        assert_eq!(pulse.tick, 5 + paid);
                        count += 1;
                        assert!(count <= duration.div_ceil(gap));
                    }
                    let expected = match tail {
                        Tail::BeforeExpiry => duration.saturating_sub(1) / gap * gap,
                        Tail::FullOnly => duration / gap * gap,
                        Tail::Prorate => duration,
                    };
                    assert_eq!(paid, expected);
                }
            }
        }
        let mut clock = Periodic::new(u64::MAX - 5, 10, 15);
        assert_eq!(clock.next_due(Tail::FullOnly), None);
        assert_eq!(
            clock.take_due(u64::MAX, Tail::Prorate).unwrap().scale(),
            0.5
        );
        assert_eq!(clock.next_due(Tail::Prorate), None);
    }
}

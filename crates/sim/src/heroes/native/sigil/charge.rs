//! The field and the replication layer spend the same amount. Only the
//! earlier fixed-tick simulation and archived traces measure it in ticks.
use super::TICK_HZ;
use halcyon_data::ability_profiles::LYRA_SIGIL_CAPACITY as CAPACITY;
use serde::{Deserialize, Serialize};

/// Spent charge in a single sample. Preserve the existing serialized
/// spent_ticks field when reading a historical trace.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum SigilDebit {
    #[serde(rename = "spent_ticks")]
    Ticks(f32),
    #[serde(rename = "spent_units")]
    Units(f32),
}

impl SigilDebit {
    pub fn units(self) -> f32 {
        match self {
            Self::Units(amount) => amount,
            Self::Ticks(ticks) => {
                const ORIGINAL_DURATION: f32 = 12.;
                CAPACITY * ticks / (ORIGINAL_DURATION * TICK_HZ as f32)
            }
        }
    }
}

// ARAL 00 #33132 and #77820 preserve tiny positive remainders after
// exactly twelve nominal seconds of consumption. Subtract in field HP
// once per sample. Rounding the field to ticks loses the last pulse.
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(untagged)]
pub(super) enum Charge {
    Ticks(f32),
    Meter { units: f32, duration: f32 },
}

impl Charge {
    pub(super) fn new(duration: f32, metered: bool) -> Self {
        if metered {
            Self::Meter {
                units: CAPACITY,
                duration,
            }
        } else {
            Self::Ticks(duration * TICK_HZ as f32)
        }
    }

    pub(super) fn seconds(self) -> f32 {
        match self {
            Self::Meter { units, duration } => units / CAPACITY * duration,
            Self::Ticks(ticks) => ticks / TICK_HZ as f32,
        }
    }

    pub(super) fn units(self) -> f32 {
        match self {
            Self::Meter { units, .. } => units,
            Self::Ticks(ticks) => SigilDebit::Ticks(ticks).units(),
        }
    }

    pub(super) fn metered(self) -> bool {
        matches!(self, Self::Meter { .. })
    }

    /// 00 #98839 distinguishes scaling the full healing budget by the
    /// fraction left from converting that fraction to seconds first.
    pub(super) fn healing(self, hps: f32, rate: f32, ratio: f32, shares: usize) -> f32 {
        let budget = match self {
            Self::Meter { units, duration } => hps * (duration / rate) * (units / CAPACITY),
            Self::Ticks(_) => hps * (self.seconds() / rate),
        };
        budget * ratio / shares as f32
    }

    /// The terminal debit is displayed in full. Retain the opening
    /// balance for the burst that precedes that debit.
    pub(super) fn spend(&mut self, ticks: f32) -> (SigilDebit, bool) {
        let (left, cost, debit) = match self {
            Self::Meter { units, duration } => {
                let cost = CAPACITY * ticks / (*duration * TICK_HZ as f32);
                (units, cost, SigilDebit::Units(cost))
            }
            Self::Ticks(left) => (left, ticks, SigilDebit::Ticks(ticks)),
        };
        let exhausted = *left <= cost;
        if !exhausted {
            *left -= cost;
        }
        (debit, exhausted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Event, HeroAbilityEvent};

    fn operand(cell: &str) -> f32 {
        let (_, bits) = cell.split_once(':').unwrap();
        f32::from_bits(u32::from_str_radix(bits, 16).unwrap())
    }

    // ARAL 00. Each debit cell contains the number of 714/715s on
    // this child, the packet index, and the original 041D f32 bits.
    fn debit(charge: &mut Charge, cell: &str, terminal: bool) {
        let (count, observed) = cell.split_once(':').unwrap();
        let heroes = count.parse::<u32>().unwrap();
        let rate = if heroes == 0 { 1 } else { 4 * heroes };
        let (payment, exhausted) =
            charge.spend(super::super::SIGIL_SAMPLE_TICKS as f32 * rate as f32);
        assert_eq!(-payment.units(), operand(observed), "{cell}");
        assert_eq!(exhausted, terminal, "{cell}");
    }

    #[test]
    fn sigil_original_balances_drive_manual_and_automatic_bursts() {
        let mut debits = 0;
        let mut heals = 0;
        let mut manual = 0;
        let mut residuals = 0;
        for line in include_str!("charge.tsv").lines().skip(1) {
            let [_, _, pulse, payments, _, shares, burst, last]: [&str; 8] =
                line.split('\t').collect::<Vec<_>>().try_into().unwrap();
            let mut charge = Charge::new(12., true);
            for cell in payments.split_ascii_whitespace() {
                debit(&mut charge, cell, false);
                debits += 1;
            }
            if charge.units() < 0.001 {
                assert!(charge.units() > 0.);
                residuals += 1;
            }
            if last == "-" {
                manual += 1;
            } else {
                debit(&mut charge, last, true);
                debits += 1;
            }
            // 00 #91057..70 shows two injured allies and three impacts.
            // #98835..42 has two recipients at reactivation, even though
            // only one was in the field on the preceding pulse.
            let hps = operand(pulse) * 10.;
            let amount = charge.healing(hps, 4., 0.3, shares.parse().unwrap());
            for cell in burst.split_ascii_whitespace() {
                assert_eq!(amount, operand(cell), "{cell}");
                heals += 1;
            }
        }
        assert_eq!((debits, heals, manual, residuals), (254, 25, 4, 3));
    }

    #[test]
    fn sigil_debit_round_trips_current_and_original_tick_traces() {
        for debit in [SigilDebit::Ticks(16.), SigilDebit::Units(100.)] {
            let legacy = matches!(debit, SigilDebit::Ticks(_));
            let event = Event::HeroAbility(HeroAbilityEvent::LyraSigilDrain {
                source: 1,
                field: (!legacy).then_some(77),
                debit,
                exhausted: !legacy,
            });
            let value = serde_json::to_value(&event).unwrap();
            let cost = &value["LyraSigilDrain"];
            assert_eq!(cost.get("spent_ticks").is_some(), legacy);
            assert_eq!(cost.get("spent_units").is_some(), !legacy);
            assert_eq!(cost.get("field").is_none(), legacy);
            assert_eq!(serde_json::from_value::<Event>(value).unwrap(), event);
        }
    }
}

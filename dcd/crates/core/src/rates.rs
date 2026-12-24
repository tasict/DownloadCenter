//! The download speed of the last 15 minutes, for the graph of the widget. In
//! memory only.

use std::collections::BTreeMap;

/// Seconds per sample.
const SLOT: i64 = 10;
const SLOTS: usize = 90;

/// The download rate of every owner per 10 seconds of the wall clock. A slot
/// keeps the last rate seen in it; one that was missed reads as 0, so that the
/// history always covers the same time.
#[derive(Clone, Debug)]
pub struct RateHistory {
    slots: Vec<Sample>,
}

#[derive(Clone, Debug, Default)]
struct Sample {
    slot: Option<i64>,
    rates: BTreeMap<String, i64>,
}

impl Default for RateHistory {
    fn default() -> RateHistory {
        RateHistory {
            slots: vec![Sample::default(); SLOTS],
        }
    }
}

impl RateHistory {
    /// Notes the rates (bytes per second) of the owners at a Unix time.
    pub fn record(&mut self, now: i64, rates: BTreeMap<String, i64>) {
        let slot = now.div_euclid(SLOT);
        self.slots[place(slot)] = Sample {
            slot: Some(slot),
            rates,
        };
    }

    /// The rates up to now, oldest first, of the owners `sees` accepts.
    pub fn sum(&self, now: i64, sees: impl Fn(&str) -> bool) -> Vec<i64> {
        let last = now.div_euclid(SLOT);
        (1 - SLOTS as i64..=0)
            .map(|back| {
                let slot = last + back;
                let sample = &self.slots[place(slot)];
                if sample.slot != Some(slot) {
                    return 0;
                }
                sample
                    .rates
                    .iter()
                    .filter(|(owner, _)| sees(owner))
                    .map(|(_, rate)| rate)
                    .sum()
            })
            .collect()
    }
}

fn place(slot: i64) -> usize {
    slot.rem_euclid(SLOTS as i64) as usize
}

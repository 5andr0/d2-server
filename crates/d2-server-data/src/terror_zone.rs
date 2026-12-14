//! Native offline Terror Zones. Times are UTC Unix seconds. A game freezes its first
//! player's level when installing a zone and keeps it until that zone expires.

use std::sync::{Arc, Mutex};

use serde::Deserialize;
use sha1::{Digest, Sha1};

use crate::archives::ArchiveError;
use crate::data_source::DataSource;

mod config;
use config::{Difficulties, ManualGroup, Zone};

#[cfg(test)]
mod tests;

const MEMBER: &str = "data/hd/global/excel/desecratedzones.json";

/// The difficulty defaults applied before champion and unique level bonuses.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
pub struct Rules {
    #[serde(rename = "bound_incl_min")]
    pub min: i32,
    #[serde(rename = "bound_incl_max")]
    pub max: i32,
    #[serde(default)]
    pub boost_level: i32,
    #[serde(default)]
    pub boost_experience_percent: i32,
    /// Minimum player count used for life and experience scaling.
    #[serde(default = "one_player")]
    pub difficulty_scale: i32,
}

fn one_player() -> i32 {
    1
}

impl Rules {
    /// Terrorizing an area cannot lower a monster's original level.
    pub fn monster_level(self, base: i32, reference: i32) -> i32 {
        let boosted = reference.saturating_add(self.boost_level).min(self.max);
        base.max(self.min).max(boosted)
    }

    /// Adjust the 16-bit base experience column before applying the level ratio.
    pub fn boosted_experience(self, exp: u16) -> u16 {
        let base = i64::from(exp);
        (base + base * i64::from(self.boost_experience_percent) / 100) as u16
    }
}

/// The logistic curve uses percentage points for both completion and chance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeraldCurve {
    pub asymptote: f64,
    pub vertical_shift: f64,
    pub slope: f64,
    pub midpoint: f64,
}

/// Spawn chance and leader bonuses for one Herald tier.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub struct HeraldTier {
    #[serde(flatten, deserialize_with = "config::herald_curve")]
    pub curve: Option<HeraldCurve>,
    #[serde(rename = "herald_health_boost_percent")]
    pub health_percent: u32,
    #[serde(rename = "herald_damage_boost_percent")]
    pub damage_percent: i32,
    #[serde(default, rename = "herald_treasure_class_level_boost")]
    pub treasure_level: i32,
}

/// Levels sharing a zone data id contribute to the same Herald progress.
#[derive(Clone, Debug, PartialEq)]
pub struct HeraldLevel {
    pub level_id: u32,
    pub zone_data_id: String,
    pub zone_completion_weight: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ActiveZone {
    pub id: String,
    /// Level ids in installation order.
    pub levels: Vec<u32>,
    /// Exclusive end, shortened when the schedule ends mid-slot.
    pub expires_at: i64,
    pub rules: Rules,
    /// Ordered by one-based tier. Empty if disabled for this schedule and difficulty.
    pub herald_tiers: Vec<HeraldTier>,
    /// Only levels with installed completion metadata participate.
    pub herald_levels: Vec<HeraldLevel>,
}

impl ActiveZone {
    pub fn herald_level(&self, level_id: u32) -> Option<&HeraldLevel> {
        self.herald_levels.iter().find(|level| level.level_id == level_id)
    }

    /// Per-kill probability for a one-based tier and a single population.
    /// For groups of differently weighted levels, use the weighted completion instead.
    pub fn herald_chance(&self, tier: usize, kills: u32, population: u32) -> Option<f64> {
        if population == 0 || kills > population {
            return None;
        }
        self.herald_chance_at(tier, 100.0 * f64::from(kills) / f64::from(population))
    }

    /// Evaluate a one-based tier at 0–100 percent completion, returning a probability in 0..=1.
    pub fn herald_chance_at(&self, tier: usize, completion_percent: f64) -> Option<f64> {
        if !(0.0..=100.0).contains(&completion_percent) {
            return None;
        }
        let curve = self.herald_tiers.get(tier.checked_sub(1)?)?.curve?;
        let exponent = curve.slope * (curve.midpoint - completion_percent);
        let percent = curve.asymptote / (1.0 + exponent.exp()) + curve.vertical_shift;
        percent.is_finite().then(|| (percent / 100.0).clamp(0.0, 1.0))
    }

    /// Ordered (level id, terror level) pairs for the game, before per-monster adjustments.
    pub fn pairs(&self, reference: i32) -> Vec<(u32, i32)> {
        let level = self.rules.monster_level(self.rules.min, reference);
        self.levels.iter().map(|&id| (id, level)).collect()
    }
}

/// Clones share both the installed schedules and their last computed draws.
#[derive(Clone, Debug)]
pub struct Calendar(Arc<[Schedule]>);

#[derive(Debug)]
struct Schedule {
    start: i64,
    end: i64,
    duration: i64,
    period: i64,
    seed: u64,
    difficulties: Difficulties,
    zones: Vec<Zone>,
    manual: Vec<ManualGroup>,
    rotation: Mutex<Option<Rotation>>,
}

struct Slot<'a> {
    schedule: &'a Schedule,
    index: i64,
    rules: Rules,
    herald_tiers: &'a [HeraldTier],
    expires_at: i64,
}

impl Slot<'_> {
    fn activate(&self, zone: &Zone) -> ActiveZone {
        let mut rules = self.rules;
        if let Some(scale) = zone.difficulty_scale {
            rules.difficulty_scale = scale;
        }
        ActiveZone {
            id: zone.id.clone(),
            levels: zone.levels.iter().map(|level| level.level_id).collect(),
            expires_at: self.expires_at,
            rules,
            herald_tiers: self.herald_tiers.to_vec(),
            herald_levels: zone.levels.iter().filter_map(config::Level::herald_level).collect(),
        }
    }
}

impl Calendar {
    /// Non-native sources and extractions without the optional member disable the calendar.
    /// A failed read or an invalid member remains a load error.
    pub fn load(source: &mut DataSource) -> Result<Option<Self>, ArchiveError> {
        if !source.is_native_d2r() {
            return Ok(None);
        }
        source.read_bounded(MEMBER, 4 * 1024 * 1024)?
            .map(|member| Self::parse(&member.bytes))
            .transpose()
    }

    /// Decode an installed schedule document, accepting an optional UTF-8 BOM.
    pub fn parse(bytes: &[u8]) -> Result<Self, ArchiveError> {
        config::parse(bytes).map_err(|problem| ArchiveError::Layout {
            member: MEMBER.into(),
            problems: vec![problem],
        })
    }

    /// Use the installed edition key ("expansion" or "rotw") and difficulty 0 through 2.
    /// No fallback to a different edition, ladder status or difficulty.
    pub fn active(&self, now: i64, edition: &str, difficulty: u8, ladder: bool) -> Option<ActiveZone> {
        let slot = self.window(now, edition, difficulty, ladder).0?;
        let zone = slot.schedule.pick(slot.index);
        Some(slot.activate(zone))
    }

    /// Look up an explicit manual selection within the same eligible time window.
    /// Manual zones never participate in the scheduled draw. The caller owns activation.
    pub fn manual(&self, now: i64, edition: &str, difficulty: u8, ladder: bool, id: &str) -> Option<ActiveZone> {
        let slot = self.window(now, edition, difficulty, ladder).0?;
        let zone = slot.schedule.manual.iter().flat_map(|group| &group.zones).find(|zone| zone.id == id)?;
        Some(slot.activate(zone))
    }

    /// Installed act groups contain one zone each. Ambiguous groups require an explicit id.
    pub fn manual_group(&self, now: i64, edition: &str, difficulty: u8, ladder: bool, group_id: u32) -> Option<ActiveZone> {
        let slot = self.window(now, edition, difficulty, ladder).0?;
        let group = slot.schedule.manual.iter().find(|group| group.group_id == group_id)?;
        let [zone] = group.zones.as_slice() else { return None };
        Some(slot.activate(zone))
    }

    /// When to query again, including a future start or the end of a break.
    pub fn next_change(&self, now: i64, edition: &str, difficulty: u8, ladder: bool) -> Option<i64> {
        self.window(now, edition, difficulty, ladder).1
    }

    fn window(&self, now: i64, edition: &str, difficulty: u8, ladder: bool) -> (Option<Slot<'_>>, Option<i64>) {
        // Reject out-of-range clock values before doing slot arithmetic. The calendar
        // uses four-digit years, so the first second of year 10000 is outside it.
        if now >= 253_402_300_800 {
            return (None, None);
        }
        // File order gives precedence to the first eligible schedule. An earlier entry
        // becoming active can therefore shorten a later entry's window.
        let mut next = i64::MAX;
        for schedule in self.0.iter() {
            let Some((rules, herald_tiers)) = schedule.difficulties.rules(edition, difficulty, ladder) else {
                continue;
            };
            if now >= schedule.end {
                continue;
            }
            if now < schedule.start {
                next = next.min(schedule.start);
                continue;
            }
            let elapsed = now - schedule.start;
            let offset = elapsed % schedule.period;
            let start = now - offset;
            if offset >= schedule.duration {
                let resume = start + schedule.period;
                if resume < schedule.end {
                    next = next.min(resume);
                }
                continue;
            }
            let expires_at = next.min(start + schedule.duration).min(schedule.end);
            let slot = Slot { schedule, index: elapsed / schedule.period, rules, herald_tiers, expires_at };
            return (Some(slot), Some(expires_at));
        }
        (None, (next != i64::MAX).then_some(next))
    }
}

#[derive(Debug)]
struct Rotation {
    slot: i64,
    selected: usize,
    weights: Vec<f64>,
}

impl Schedule {
    fn draw(&self, slot: i64) -> f64 {
        let time = self.start + slot * self.period;
        let hash = Sha1::digest(((time as u64) ^ self.seed).to_le_bytes());
        let word = u32::from_le_bytes(hash[..4].try_into().unwrap());
        f64::from(word) / 4_294_967_296.0
    }

    fn pick(&self, slot: i64) -> &Zone {
        let count = self.zones.len();
        if count == 1 {
            return &self.zones[0];
        }
        let mut cache = self.rotation.lock().unwrap_or_else(|e| e.into_inner());
        // A backward clock adjustment must reproduce the historical draws. The usual
        // forward path only computes the slots elapsed since the last query.
        if cache.as_ref().is_some_and(|state| state.slot > slot) {
            *cache = None;
        }
        let others = (count - 1) as f64;
        let state = cache.get_or_insert_with(|| {
            let selected = (self.draw(-1) * count as f64) as usize;
            let mut weights = vec![1.0 / others; count];
            weights[selected] = 0.0;
            Rotation { slot: -1, selected, weights }
        });
        while state.slot < slot {
            state.slot += 1;
            let draw = self.draw(state.slot);
            let mut cumulative = 0.0;
            let winner = state.weights.iter().position(|weight| {
                cumulative += *weight;
                cumulative > draw
            });
            // Redistribute the winner's weight to every other zone, leaving the
            // winner ineligible for the next draw. Preserve the final-bin fallback.
            state.selected = winner.unwrap_or(count - 1);
            if let Some(index) = winner {
                let share = state.weights[index] / others;
                for weight in &mut state.weights {
                    *weight += share;
                }
            }
            state.weights[state.selected] = 0.0;
        }
        &self.zones[state.selected]
    }
}

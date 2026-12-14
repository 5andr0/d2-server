use std::collections::HashSet;
use std::sync::Mutex;

use serde::Deserialize;

use super::{Calendar, HeraldCurve, HeraldLevel, HeraldTier, Rules, Schedule};

#[derive(Deserialize)]
struct Document {
    desecrated_zones: Vec<Config>,
}

#[derive(Deserialize)]
struct Config {
    start_time_utc: String,
    #[serde(default)]
    end_time_utc: String,
    seed: u64,
    zone_duration_minutes: u32,
    #[serde(default)]
    break_duration_minutes: u32,
    game_difficulties: Difficulties,
    zones: Vec<Zone>,
    #[serde(default)]
    manual_zones: Vec<ManualGroup>,
}

#[derive(Debug, Deserialize)]
pub(super) struct ManualGroup {
    pub group_id: u32,
    pub zones: Vec<Zone>,
}

#[derive(Debug, Deserialize)]
pub(super) struct Zone {
    pub id: String,
    pub levels: Vec<Level>,
    pub difficulty_scale: Option<i32>,
}

#[derive(Debug, Deserialize)]
pub(super) struct Level {
    pub level_id: u32,
    zone_data_id: Option<String>,
    zone_completion_weight: Option<f64>,
}

impl Level {
    pub(super) fn herald_level(&self) -> Option<HeraldLevel> {
        Some(HeraldLevel {
            level_id: self.level_id,
            zone_data_id: self.zone_data_id.clone()?,
            zone_completion_weight: self.zone_completion_weight?,
        })
    }
}

/// A schedule can specify leader bonuses without a spawn curve.
pub(super) fn herald_curve<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<HeraldCurve>, D::Error> {
    #[derive(Deserialize)]
    struct Fields {
        zone_chance_asymptote: Option<f64>,
        zone_chance_vertical_shift: Option<f64>,
        zone_chance_slope: Option<f64>,
        zone_chance_midpoint: Option<f64>,
    }
    let fields = Fields::deserialize(deserializer)?;
    match (
        fields.zone_chance_asymptote,
        fields.zone_chance_vertical_shift,
        fields.zone_chance_slope,
        fields.zone_chance_midpoint,
    ) {
        (None, None, None, None) => Ok(None),
        (Some(asymptote), Some(vertical_shift), Some(slope), Some(midpoint)) => {
            Ok(Some(HeraldCurve { asymptote, vertical_shift, slope, midpoint }))
        }
        _ => Err(serde::de::Error::custom("incomplete Herald chance curve")),
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct Difficulties {
    expansion: Option<Edition>,
    rotw: Option<Edition>,
}

#[derive(Debug, Deserialize)]
struct Edition {
    normal: Option<Difficulty>,
    nightmare: Option<Difficulty>,
    hell: Option<Difficulty>,
}

#[derive(Debug, Deserialize)]
struct Difficulty {
    #[serde(default)]
    ladder_enabled: bool,
    #[serde(default)]
    non_ladder_enabled: bool,
    #[serde(default)]
    max_herald_tiers: usize,
    defaults: Option<Defaults>,
}

#[derive(Debug, Deserialize)]
struct Defaults {
    #[serde(flatten)]
    rules: Rules,
    #[serde(default)]
    herald_tiers: Vec<HeraldTier>,
}

impl Difficulties {
    pub(super) fn rules(&self, edition: &str, difficulty: u8, ladder: bool) -> Option<(Rules, &[HeraldTier])> {
        let version = match edition {
            "expansion" => self.expansion.as_ref()?,
            "rotw" => self.rotw.as_ref()?,
            _ => return None,
        };
        let row = match difficulty {
            0 => version.normal.as_ref()?,
            1 => version.nightmare.as_ref()?,
            2 => version.hell.as_ref()?,
            _ => return None,
        };
        let enabled = if ladder { row.ladder_enabled } else { row.non_ladder_enabled };
        let defaults = row.defaults.as_ref()?;
        enabled.then(|| (defaults.rules, &defaults.herald_tiers[..row.max_herald_tiers]))
    }

    fn validate(&self) -> Result<(), String> {
        for (edition, data) in [("expansion", &self.expansion), ("rotw", &self.rotw)] {
            let Some(data) = data else { continue };
            for (name, row) in [("normal", &data.normal), ("nightmare", &data.nightmare), ("hell", &data.hell)] {
                let Some(row) = row else { continue };
                match &row.defaults {
                    None if row.ladder_enabled || row.non_ladder_enabled => {
                        return Err(format!("{edition}.{name} enabled without defaults"));
                    }
                    Some(Defaults { rules, .. }) if rules.min > rules.max || rules.difficulty_scale < 1 => {
                        return Err(format!("{edition}.{name} invalid level bounds or difficulty_scale"));
                    }
                    Some(defaults) if row.max_herald_tiers > defaults.herald_tiers.len() => {
                        return Err(format!("{edition}.{name} max_herald_tiers exceeds the installed tier count"));
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }
}

pub(super) fn parse(bytes: &[u8]) -> Result<Calendar, String> {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let doc: Document = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    if doc.desecrated_zones.is_empty() {
        return Err("empty desecrated_zones".into());
    }
    let mut schedules = Vec::new();
    for (index, config) in doc.desecrated_zones.into_iter().enumerate() {
        schedules.push(config.schedule().map_err(|error| format!("desecrated_zones[{index}]: {error}"))?);
    }
    Ok(Calendar(schedules.into()))
}

impl Config {
    fn schedule(mut self) -> Result<Schedule, String> {
        let start = utc(&self.start_time_utc).ok_or("invalid start_time_utc")?;
        let end = if self.end_time_utc.is_empty() {
            i64::MAX
        } else {
            utc(&self.end_time_utc).filter(|&value| value > start).ok_or("invalid end_time_utc")?
        };
        if self.zone_duration_minutes == 0 {
            return Err("zero zone_duration_minutes".into());
        }
        self.game_difficulties.validate()?;
        validate_zones(&mut self.zones)?;
        let mut groups = HashSet::new();
        for group in &mut self.manual_zones {
            if !groups.insert(group.group_id) {
                return Err(format!("duplicate manual group {}", group.group_id));
            }
            validate_zones(&mut group.zones)?;
        }
        let duration = i64::from(self.zone_duration_minutes) * 60;
        Ok(Schedule {
            start,
            end,
            duration,
            period: duration + i64::from(self.break_duration_minutes) * 60,
            seed: self.seed,
            difficulties: self.game_difficulties,
            zones: self.zones,
            manual: self.manual_zones,
            rotation: Mutex::new(None),
        })
    }
}

fn validate_zones(zones: &mut Vec<Zone>) -> Result<(), String> {
    // The rotation counts only named zones, keeping the first occurrence of each id.
    let mut ids = HashSet::new();
    zones.retain(|zone| !zone.id.is_empty() && ids.insert(zone.id.clone()));
    if zones.is_empty() {
        return Err("no named zones".into());
    }
    for zone in zones {
        // Level zero is the Null row. An installed zone may include this placeholder.
        zone.levels.retain(|level| level.level_id != 0);
        if zone.levels.is_empty() {
            return Err(format!("{}: missing or invalid levels", zone.id));
        }
        for level in &zone.levels {
            match (&level.zone_data_id, level.zone_completion_weight) {
                (None, None) => {}
                (Some(id), Some(weight)) if !id.is_empty() && weight > 0.0 => {}
                _ => return Err(format!("{}: invalid Herald group or weight for level {}", zone.id, level.level_id)),
            }
        }
        if zone.difficulty_scale.is_some_and(|scale| scale < 1) {
            return Err(format!("{}: invalid difficulty_scale", zone.id));
        }
    }
    Ok(())
}

/// Strict Gregorian YYYY-MM-DD HH:MM:SS, independent of the host time zone.
fn utc(text: &str) -> Option<i64> {
    if text.len() != 19 || !text.is_ascii() {
        return None;
    }
    let field = |s: &str| {
        if !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        s.parse::<i64>().ok()
    };
    let (date, time) = text.split_once(' ')?;
    if date.len() != 10 || &date[4..5] != "-" || &date[7..8] != "-" || &time[2..3] != ":" || &time[5..6] != ":" {
        return None;
    }
    let (year, month, day) = (field(&date[..4])?, field(&date[5..7])?, field(&date[8..])?);
    let (hour, minute, second) = (field(&time[..2])?, field(&time[3..5])?, field(&time[6..])?);
    if year == 0 || !(1..=12).contains(&month) || hour >= 24 || minute >= 60 || second >= 60 {
        return None;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let months = [31, 28 + i64::from(leap), 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let index = month as usize - 1;
    if !(1..=months[index]).contains(&day) {
        return None;
    }
    let prior_days = |years: i64| years * 365 + years / 4 - years / 100 + years / 400;
    let days = prior_days(year - 1) - prior_days(1969) + months[..index].iter().sum::<i64>() + day - 1;
    Some(days * 86400 + hour * 3600 + minute * 60 + second)
}

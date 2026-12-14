use std::{env, fs};

use serde_json::{Value, json};

use super::*;

fn schedule() -> Value {
    json!({
        "start_time_utc": "1970-01-01 00:00:00",
        "end_time_utc": "",
        "zone_duration_minutes": 2,
        "break_duration_minutes": 1,
        "seed": u64::MAX,
        "game_difficulties": {
            "expansion": {
                "normal": {
                    "ladder_enabled": true,
                    "defaults": {
                        "bound_incl_min": 7, "bound_incl_max": 50,
                        "boost_level": 4, "boost_experience_percent": 35
                    }
                },
                "hell": { "ladder_enabled": false, "non_ladder_enabled": false }
            },
            "rotw": {
                "hell": {
                    "non_ladder_enabled": true,
                    "defaults": { "bound_incl_min": 62, "bound_incl_max": 90, "difficulty_scale": 3 }
                }
            }
        },
        "zones": [
            {"id": "first", "levels": [{"level_id": 19}, {"level_id": 0}, {"level_id": 2}]},
            {"id": "first", "levels": [{"level_id": 22}]},
            {"id": "", "levels": []}
        ],
        "manual_zones": [
            {"group_id": 4, "zones": [
                {"id": "chosen", "difficulty_scale": 5, "levels": [{"level_id": 4}]}
            ]}
        ]
    })
}

fn document(config: Value) -> Vec<u8> {
    serde_json::to_vec(&json!({"desecrated_zones": [config]})).unwrap()
}

#[test]
fn native_d2r_calendar_optional_member_and_errors() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(MEMBER);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::create_dir_all(dir.path().join("data/global")).unwrap();
    fs::write(dir.path().join("data/global/dataversionbuild.txt"), b"95032").unwrap();
    let load = || Calendar::load(&mut DataSource::open_native_d2r(dir.path()).unwrap());
    assert!(load().unwrap().is_none());
    fs::write(&path, b"{}").unwrap();
    assert!(matches!(load(), Err(ArchiveError::Layout { member, .. }) if member == MEMBER));
    fs::write(&path, [b"\xef\xbb\xbf".as_slice(), &document(schedule())].concat()).unwrap();
    assert!(load().unwrap().is_some());
    let mut compatibility = DataSource::open_d2r(dir.path()).unwrap();
    assert!(Calendar::load(&mut compatibility).unwrap().is_none());
}

#[test]
fn native_d2r_calendar_eligibility_manual_order_and_boosts() {
    let calendar = Calendar::parse(&document(schedule())).unwrap();
    for (edition, difficulty, ladder) in [
        ("expansion", 0, false), ("expansion", 1, true), ("expansion", 2, true),
        ("rotw", 2, true), ("rotw", 0, true), ("classic", 0, true), ("rotw", 3, false),
    ] {
        assert!(calendar.active(0, edition, difficulty, ladder).is_none());
        assert!(calendar.manual_group(0, edition, difficulty, ladder, 4).is_none());
        assert_eq!(calendar.next_change(0, edition, difficulty, ladder), None);
    }
    let zone = calendar.active(0, "expansion", 0, true).unwrap();
    assert_eq!(zone.pairs(8), [(19, 12), (2, 12)]);
    assert_eq!(zone.rules.monster_level(1, 1), 7);
    assert_eq!(zone.rules.monster_level(5, 80), 50);
    assert_eq!(zone.rules.monster_level(60, 80), 60);
    assert_eq!(zone.rules.difficulty_scale, 1);
    assert_eq!(zone.rules.boosted_experience(101), 136);
    assert_eq!(zone.rules.boosted_experience(50_000), 1964);
    let hell = calendar.active(0, "rotw", 2, false).unwrap();
    assert_eq!(hell.rules.difficulty_scale, 3);
    assert_eq!(hell.pairs(1), [(19, 62), (2, 62)]);
    let manual = calendar.manual_group(45, "rotw", 2, false, 4).unwrap();
    assert_eq!(manual.rules.difficulty_scale, 5);
    assert_eq!(manual.levels, [4]);
    assert_eq!(manual.expires_at, 120);
    assert_eq!(calendar.manual(45, "rotw", 2, false, "chosen"), Some(manual));
    assert!(calendar.manual(45, "rotw", 2, false, "first").is_none());
    assert!(calendar.manual_group(120, "rotw", 2, false, 4).is_none());
}

#[test]
fn native_d2r_calendar_utc_break_end_and_precedence() {
    let mut config = schedule();
    config["start_time_utc"] = json!("2000-02-29 00:00:00");
    config["end_time_utc"] = json!("2000-02-29 00:03:20");
    let calendar = Calendar::parse(&document(config.clone())).unwrap();
    let start = 951_782_400_i64;
    for (offset, expires, next) in [
        (-1, None, Some(0_i64)), (0, Some(120), Some(120)), (119, Some(120), Some(120)),
        (120, None, Some(180)), (179, None, Some(180)), (180, Some(200), Some(200)),
        (199, Some(200), Some(200)), (200, None, None),
    ] {
        let active = calendar.active(start + offset, "expansion", 0, true);
        assert_eq!(active.map(|zone| zone.expires_at - start), expires);
        assert_eq!(calendar.next_change(start + offset, "expansion", 0, true), next.map(|n| n + start));
    }

    let mut fallback = schedule();
    fallback["start_time_utc"] = json!("2000-02-28 23:59:50");
    fallback["zones"][0]["id"] = json!("fallback");
    fallback["zones"].as_array_mut().unwrap().truncate(1);
    let bytes = serde_json::to_vec(&json!({"desecrated_zones": [config, fallback]})).unwrap();
    let calendar = Calendar::parse(&bytes).unwrap();
    let zone = calendar.active(start - 1, "expansion", 0, true).unwrap();
    assert_eq!(zone.id, "fallback");
    assert_eq!(zone.expires_at, start);
    assert_eq!(calendar.active(start, "expansion", 0, true).unwrap().id, "first");
}

#[test]
fn native_d2r_calendar_rotation_can_seek_and_rewind() {
    let mut config = schedule();
    config["zones"] = json!([
        {"id": "one", "levels": [{"level_id": 11}]},
        {"id": "two", "levels": [{"level_id": 12}]},
        {"id": "three", "levels": [{"level_id": 13}]}
    ]);
    let bytes = document(config);
    let calendar = Calendar::parse(&bytes).unwrap();
    let at = |c: &Calendar, n: i64| c.active(n * 180, "expansion", 0, true).unwrap().id;
    let draws: Vec<_> = (0..100).map(|n| at(&calendar, n)).collect();
    assert!(draws.windows(2).all(|pair| pair[0] != pair[1]));
    let other = Calendar::parse(&bytes).unwrap();
    for n in [57, 57, 99, 0, 98] {
        assert_eq!(at(&other, n), draws[n as usize]);
    }
}

#[test]
fn native_d2r_calendar_refuses_malformed_config() {
    for (key, value) in [
        ("start_time_utc", json!("1900-02-29 00:00:00")),
        ("start_time_utc", json!("1970-01-01 24:00:00")),
        ("end_time_utc", json!("1969-12-31 23:59:59")),
        ("zone_duration_minutes", json!(0)),
        ("break_duration_minutes", json!(-1)),
        ("zones", json!([])),
        ("zones", json!([{"id":"empty", "levels":[{"level_id":0}]}])),
        ("manual_zones", json!([{"group_id":1}])),
    ] {
        let mut config = schedule();
        config[key] = value;
        assert!(Calendar::parse(&document(config)).is_err(), "{key}");
    }
    let mut config = schedule();
    config["game_difficulties"]["expansion"]["normal"]["defaults"]["bound_incl_max"] = json!(2);
    assert!(Calendar::parse(&document(config)).is_err());
}

#[test]
fn native_d2r_calendar_herald_tiers_follow_the_enabled_difficulty_and_cap() {
    let mut config = schedule();
    let hell = &mut config["game_difficulties"]["rotw"]["hell"];
    hell["max_herald_tiers"] = json!(1);
    hell["defaults"]["herald_tiers"] = json!([
        {"herald_health_boost_percent": 20, "herald_damage_boost_percent": 12},
        {"herald_health_boost_percent": 40, "herald_damage_boost_percent": 25}
    ]);
    let calendar = Calendar::parse(&document(config.clone())).unwrap();
    assert!(calendar.active(0, "expansion", 0, true).unwrap().herald_tiers.is_empty());
    assert!(calendar.active(0, "rotw", 2, true).is_none());
    let zone = calendar.active(0, "rotw", 2, false).unwrap();
    assert_eq!(zone.herald_tiers, [HeraldTier { curve: None, health_percent: 20, damage_percent: 12, treasure_level: 0 }]);
    assert_eq!(zone.herald_chance(1, 50, 100), None);
    assert_eq!(calendar.manual_group(0, "rotw", 2, false, 4).unwrap().herald_tiers, zone.herald_tiers);
    config["game_difficulties"]["rotw"]["hell"]["max_herald_tiers"] = json!(3);
    assert!(Calendar::parse(&document(config)).is_err());
}

#[test]
fn native_d2r_calendar_herald_chance_checks_inputs_and_bounds() {
    let mut config = schedule();
    let hell = &mut config["game_difficulties"]["rotw"]["hell"];
    hell["max_herald_tiers"] = json!(1);
    hell["defaults"]["herald_tiers"] = json!([{
        "herald_health_boost_percent": 20, "herald_damage_boost_percent": 12,
        "zone_chance_asymptote": 200, "zone_chance_vertical_shift": -25,
        "zone_chance_slope": 1, "zone_chance_midpoint": 50.5
    }]);
    let calendar = Calendar::parse(&document(config.clone())).unwrap();
    let zone = calendar.active(0, "rotw", 2, false).unwrap();
    assert_eq!(zone.herald_chance(0, 1, 2), None);
    assert_eq!(zone.herald_chance(2, 1, 2), None);
    assert_eq!(zone.herald_chance(1, 0, 0), None);
    assert_eq!(zone.herald_chance(1, 3, 2), None);
    assert_eq!(zone.herald_chance_at(1, f64::NAN), None);
    assert_eq!(zone.herald_chance_at(1, -1.0), None);
    assert_eq!(zone.herald_chance_at(1, 101.0), None);
    assert_eq!(zone.herald_chance(1, 0, 2), Some(0.0));
    assert_eq!(zone.herald_chance(1, 101, 200), Some(0.75));
    assert_eq!(zone.herald_chance_at(1, 50.5), Some(0.75));
    assert_eq!(zone.herald_chance(1, u32::MAX, u32::MAX), Some(1.0));
    config["game_difficulties"]["rotw"]["hell"]["defaults"]["herald_tiers"][0]["zone_chance_slope"] = Value::Null;
    assert!(Calendar::parse(&document(config)).is_err());
}

#[test]
fn native_d2r_calendar_herald_levels_require_a_group_and_positive_weight() {
    let mut config = schedule();
    config["zones"][0]["levels"][0]["zone_data_id"] = json!("group");
    assert!(Calendar::parse(&document(config.clone())).is_err());
    config["zones"][0]["levels"][0]["zone_completion_weight"] = json!(0);
    assert!(Calendar::parse(&document(config)).is_err());
}

#[test]
fn native_d2r_calendar_installed_offline_slots() {
    let mut paths = Vec::new();
    for variable in ["D2_SERVER_TEST_DATA_D2R", "D2_SERVER_TEST_DATA_D2R_INSTALL"] {
        if let Some(value) = env::var_os(variable) {
            paths.extend(env::split_paths(&value));
        }
    }
    if paths.is_empty() {
        eprintln!("skipped: no D2R extraction or installation configured");
        return;
    }
    for path in paths {
        let mut source = DataSource::open_native_d2r(&path).unwrap();
        let Some(calendar) = Calendar::load(&mut source).unwrap() else {
            assert!(!path.join(".build.info").is_file(), "missing {MEMBER} in {}", path.display());
            continue;
        };
        let start = 1_764_892_800;
        let first = calendar.active(start, "expansion", 2, false).unwrap();
        assert!(first.herald_tiers.is_empty());
        assert_eq!(first.herald_chance(1, 70, 100), None);
        for ladder in [false, true] {
            for d in [0, 1] {
                assert!(calendar.active(start, "rotw", d, ladder).unwrap().herald_tiers.is_empty());
            }
            let hell = calendar.active(start, "rotw", 2, ladder).unwrap();
            assert_eq!(hell.herald_tiers.len(), 5);
            assert_eq!(hell.herald_tiers[0].treasure_level, 0);
            let last = hell.herald_tiers[4];
            assert_eq!((last.health_percent, last.damage_percent, last.treasure_level), (2000, 150, 12));
            let full = [0.039320966, 0.029264912, 0.029264912, 0.025360440, 0.023460867];
            for (index, expected) in full.into_iter().enumerate() {
                let chance = hell.herald_chance(index + 1, 100, 100).unwrap();
                assert!((chance - expected).abs() < 1e-9, "tier {}: {chance}", index + 1);
            }
            assert!((hell.herald_chance(1, 7, 10).unwrap() - 0.017645254).abs() < 1e-9);
            assert!((hell.herald_chance(1, 71, 100).unwrap() - 0.018565631).abs() < 1e-9);
            assert_eq!(hell.herald_chance(2, 42, 100), Some(0.0));
            assert!(hell.herald_chance(2, 43, 100).unwrap() > 0.0);
            assert_ne!(hell.herald_level(66).unwrap().zone_data_id, hell.herald_level(67).unwrap().zone_data_id);
            assert!(hell.levels.contains(&73));
            assert!(hell.herald_level(73).is_none());
            let act = calendar.manual_group(start, "rotw", 2, ladder, 1).unwrap();
            let group = act.herald_level(32).unwrap();
            assert_eq!(group.zone_completion_weight, 0.5);
            assert_eq!(group.zone_data_id, act.herald_level(37).unwrap().zone_data_id);
            let weight: f64 = act
                .herald_levels
                .iter()
                .filter(|level| level.zone_data_id == group.zone_data_id)
                .map(|level| level.zone_completion_weight)
                .sum();
            assert_eq!(weight, 8.5);
        }
        assert_eq!(first.id, "Act2-TalRashas");
        assert_eq!(first.expires_at, start + 1800);
        assert_eq!(first.rules.monster_level(1, 99), 96);
        assert_eq!(first.rules.boosted_experience(100), 125);
        let second = calendar.active(first.expires_at, "rotw", 0, true).unwrap();
        assert_eq!(second.id, "Act1-DarkWood");
        assert_eq!(second.rules.monster_level(1, 99), 45);
        for group in 1..=5 {
            let zone = calendar.manual_group(start, "rotw", 1, true, group).unwrap();
            assert!(!zone.levels.contains(&0));
        }
    }
}

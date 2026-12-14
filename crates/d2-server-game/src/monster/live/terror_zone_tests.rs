use super::*;
use crate::monster::live_tests::fixture_rules;
use crate::terror_zone::{HeraldTier, Rules as ZoneRules};
use combat::{summon::montype, umod::UmodInit};

fn zone() -> ActiveZone {
    ActiveZone {
        id: "test".into(),
        levels: vec![2, 8],
        expires_at: 3600,
        rules: ZoneRules { min: 1, max: 45, boost_level: 2, boost_experience_percent: 25, difficulty_scale: 1 },
        herald_tiers: Vec::new(),
        herald_levels: Vec::new(),
    }
}

fn area() -> Area {
    let mut rules = fixture_rules();
    rules.states.flags.resize(190, 0);
    rules.class.min_hp = [8; 3];
    rules.class.exp = [11; 3];
    let ordinary = rules.monlvl[1];
    rules.monlvl.resize(50, ordinary);
    rules.monlvl[32].hp[3] = 200;
    rules.monlvl[32].ac[3] = 300;
    rules.monlvl[32].xp[3] = 175;
    Area::new(rules, &Game::default(), &[], &[])
}

fn spawn(guid: u32, level: i32) -> SpawnSpec {
    SpawnSpec {
        guid, x: 10 + 3 * guid as i32, y: 10, seed: (17, 666), room: 0, class: None,
        creation_level: Some(CreationLevel { id: level, ..Default::default() }),
    }
}

fn pack(guid: u32, champion: bool) -> MonsterTraits {
    let umods = if champion { vec![4, 16] } else { vec![4] };
    MonsterTraits {
        guid,
        monster_type: if champion { montype::CHAMPION } else { montype::UNIQUE },
        umod_inits: umods.iter().map(|&umod| UmodInit { umod, apply: true, ..Default::default() }).collect(),
        umods,
        ..Default::default()
    }
}

#[test]
fn raw_experience_and_level_precede_ratios_player_count_and_pack_bonuses() {
    let mut area = area();
    area.set_terror_zone(Some(&zone()), 30);
    area.add_spawns(&Game::default(), &[spawn(1, 2), spawn(2, 8), spawn(3, 2)], 1);
    area.apply_monster_traits(&[pack(2, true), pack(3, false)]);
    // The bonus rounds 11 to 13 before the 175% ratio, giving 22 instead of 23.
    for (unit, (level, experience)) in area.st.units.iter().zip([(32, 22), (34, 66), (35, 110)]) {
        assert!(unit.desecrated() && unit.state(DESECRATED));
        assert_eq!(unit.stat(stat::LEVEL), level);
        assert_eq!(unit.stat(stat::MAXHP), 16 << 8);
        assert_eq!(unit.stat(stat::ARMORCLASS), 15);
        assert_eq!(unit.stat(stat::EXPERIENCE), experience);
    }
    let pair = push_monster(&mut area.st, &spawn(4, 2), 2);
    assert_eq!(area.st.units[pair.id as usize].stat(stat::EXPERIENCE), 33);
}

#[test]
fn difficulty_scale_is_a_floor_for_life_and_experience() {
    let mut area = area();
    let mut active = zone();
    active.rules.difficulty_scale = 3;
    area.set_terror_zone(Some(&active), 30);
    for (guid, players, count, hp, xp) in [(1, 1, 3, 32, 44), (2, 4, 4, 40, 55)] {
        let monster = push_monster(&mut area.st, &spawn(guid, 2), players);
        let unit = &area.st.units[monster.id as usize];
        assert_eq!(unit.stat(stat::MONSTER_PLAYERCOUNT), count);
        assert_eq!((unit.stat(stat::MAXHP), unit.stat(stat::EXPERIENCE)), (hp << 8, xp));
    }
}

#[test]
fn only_hostile_allowed_classes_in_a_real_creation_level_are_desecrated() {
    let mut area = area();
    let game = Game::default();
    area.st.combat.level_id = 2;
    let live = SpawnSpec { creation_level: None, ..spawn(1, 2) };
    area.set_terror_zone(Some(&zone()), 30);
    let unknown = push_live_monster(&mut area.st, &live, 0);
    assert!(!area.st.units[unknown.id as usize].desecrated());
    area.set_rooms([(0, ai_view::LiveRoom {
        rect: [0, 0, 50, 50], near: vec![0], seed: Seed::from_words(1, 2),
        town: false, los_draw: false, level: 8, populated: true,
    })]);
    let known = push_live_monster(&mut area.st, &SpawnSpec { guid: 2, ..live }, 0);
    assert!(area.st.units[known.id as usize].desecrated());
    // The population's original level takes precedence over the containing room.
    area.add_spawns(&game, &[spawn(3, 3)], 1);
    for (guid, align, blocked) in [(4, 1, false), (5, 2, false), (6, 0, true)] {
        area.st.rules.class.align = align;
        area.st.rules.class.cannot_desecrate = blocked;
        area.add_spawns(&game, &[spawn(guid, 8)], 1);
    }
    area.st.rules.class.cannot_desecrate = false;
    area.set_terror_zone(None, 30);
    area.add_spawns(&game, &[spawn(7, 8)], 1);
    for unit in &area.st.units[2..] {
        assert!(!unit.desecrated() && !unit.state(DESECRATED));
        assert_eq!((unit.stat(stat::LEVEL), unit.stat(stat::EXPERIENCE)), (1, 11));
    }
}

#[test]
fn nightmare_area_level_and_experience_column_are_selected_before_the_bonus() {
    let mut area = area();
    area.st.rules.difficulty = 1;
    area.st.rules.class.exp[1] = 20;
    let mut combat = combat::CombatRules::default();
    combat.sorc.level_mon_lvl = vec![[[0; 3]; 2]; 9];
    combat.sorc.level_mon_lvl[8][1][1] = 41;
    area.st.combat.rules = Some(combat);
    area.set_terror_zone(Some(&zone()), 30);
    let monster = push_monster(&mut area.st, &spawn(1, 8), 1);
    let unit = &area.st.units[monster.id as usize];
    assert!(unit.desecrated());
    assert_eq!((unit.stat(stat::LEVEL), unit.stat(stat::EXPERIENCE)), (41, 25));
}

#[test]
fn no_ratio_boss_gets_raw_bonus_and_keeps_its_higher_base_level() {
    let mut area = area();
    area.st.rules.class.flags[0] |= (1 << flag::NO_RATIO) | (1 << flag::BOSS);
    area.st.rules.class.level[0] = 40;
    area.set_terror_zone(Some(&zone()), 30);
    area.add_spawns(&Game::default(), &[spawn(1, 2)], 1);
    let unit = &area.st.units[0];
    assert!(unit.desecrated());
    assert_eq!((unit.stat(stat::LEVEL), unit.stat(stat::EXPERIENCE)), (40, 13));
}

#[test]
fn reopening_a_room_preserves_both_sides_of_a_zone_rotation() {
    let mut area = area();
    let game = Game::default();
    let save = inactive::SaveRules { save_monsters: true, restore: 1 };
    area.add_spawns(&game, &[spawn(1, 2)], 1);
    let ordinary = area.save_or_free_monster(0, &save, &mut || 0).unwrap();
    area.set_terror_zone(Some(&zone()), 30);
    area.add_spawns_with_restores(&game, &[spawn(1, 2), spawn(2, 2)], 1, std::slice::from_ref(&ordinary));
    area.restore_monster(&ordinary, &|_| false);
    assert!(!area.st.units[1].desecrated());
    assert_eq!(area.st.units[1].stat(stat::ARMORCLASS), 5);
    area.apply_monster_traits(&[pack(2, true)]);
    area.set_terror_zone(None, 0);
    let champion = area.save_or_free_monster(2, &save, &mut || 0).unwrap();
    area.add_spawns_with_restores(&game, &[spawn(2, 2)], 1, std::slice::from_ref(&champion));
    assert_eq!(area.st.units[3].stat(stat::LEVEL), 32);
    area.apply_monster_traits(&[pack(2, true)]);
    area.restore_monster(&champion, &|_| false);
    let unit = &area.st.units[3];
    assert!(unit.desecrated() && unit.state(DESECRATED));
    assert_eq!(unit.stat(stat::ARMORCLASS), 15);
    assert_eq!((unit.stat(stat::LEVEL), unit.stat(stat::EXPERIENCE)), (34, 66));
}

#[test]
fn herald_tier_requires_an_eligible_native_hell_unique_and_survives_rotation() {
    use crate::item::tc::native::HERALD_TIER;
    use combat::cstat::DAMAGEPERCENT;

    let mut active = zone();
    active.herald_tiers.push(HeraldTier { curve: None, health_percent: 150, damage_percent: 30, treasure_level: 3 });
    let mut area = area();
    area.st.rules.states.flags.resize(HERALD as usize + 1, 0);
    area.set_terror_zone(Some(&active), 30);
    let game = Game::default();
    for (n, (native, difficulty, level, blocked, flags, tier)) in [
        (false, 2, 2, false, montype::UNIQUE, 1),
        (true, 1, 2, false, montype::UNIQUE, 1),
        (true, 2, 3, false, montype::UNIQUE, 1),
        (true, 2, 2, true, montype::UNIQUE, 1),
        (true, 2, 2, false, 0, 1),
        (true, 2, 2, false, montype::UNIQUE | montype::CHAMPION, 1),
        (true, 2, 2, false, montype::UNIQUE | montype::SUPERUNIQUE, 1),
        (true, 2, 2, false, montype::MINION, 1),
        (true, 2, 2, false, montype::UNIQUE, 0),
        (true, 2, 2, false, montype::UNIQUE, 2),
    ].into_iter().enumerate() {
        area.st.rules.native_d2r = native;
        area.st.rules.difficulty = difficulty;
        area.st.rules.class.cannot_herald = blocked;
        let guid = n as u32 + 1;
        area.add_spawns(&game, &[spawn(guid, level)], 1);
        area.apply_monster_traits(&[MonsterTraits { guid, monster_type: flags, herald_tier: tier, ..Default::default() }]);
        let u = &area.st.units[n];
        assert_eq!(u.stat(HERALD_TIER), 0);
        assert!(!u.state(HERALD));
    }

    let id = area.st.units.len();
    let spec = spawn(11, 2);
    area.add_spawns(&game, std::slice::from_ref(&spec), 1);
    area.st.units[id].set(DAMAGEPERCENT, 17);
    area.apply_monster_traits(&[MonsterTraits { herald_tier: 1, ..pack(11, false) }]);
    let check = |unit: &Unit| {
        assert!(unit.state(HERALD) && unit.state(DESECRATED));
        assert_eq!((unit.stat(HERALD_TIER), unit.stat(DAMAGEPERCENT)), (1, 47));
        assert_eq!((unit.stat(stat::MAXHP), unit.stat(stat::HITPOINTS)), (20 << 8, 20 << 8));
        assert_eq!((unit.stat(stat::LEVEL), unit.stat(stat::EXPERIENCE)), (35, 65));
        assert_eq!(unit.terror.unwrap().herald.unwrap().treasure_level, 3);
    };
    check(&area.st.units[id]);
    let save = inactive::SaveRules { save_monsters: true, restore: 1 };
    let record = area.save_or_free_monster(id as UnitId, &save, &mut || 0).unwrap();
    area.set_terror_zone(None, 0);
    area.add_spawns_with_restores(&game, &[spec], 1, std::slice::from_ref(&record));
    area.apply_monster_traits(&[pack(11, false)]);
    area.restore_monster(&record, &|_| false);
    check(area.st.units.last().unwrap());
}

#[test]
fn installed_herald_death_rolls_a_sunder_with_the_original_item_level() {
    use crate::data_source::DataSource;
    use crate::item::{affix::mod_total, drop::quality, ground::{Loot, LootData}};
    use crate::live_handoff::{ClassTables, LiveGame};
    use crate::terror_zone::Calendar;
    use std::sync::Arc;

    let Some(paths) = std::env::var_os("D2_SERVER_TEST_DATA_D2R_INSTALL") else { return };
    for path in std::env::split_paths(&paths) {
        let mut source = DataSource::open_native_d2r(&path).unwrap();
        let calendar = Calendar::load(&mut source).unwrap().unwrap();
        let active = calendar.active(1_764_892_800, "rotw", 2, false).unwrap();
        let game = Game::default();
        let tables = ClassTables::read(&mut source).unwrap();
        let rules = tables.rules(5, LiveGame { difficulty: 2, expansion: true, multiplayer: true }).unwrap();
        let mut area = Area::new(rules, &game, &[], &[]);
        area.set_terror_zone(Some(&active), 79);
        area.add_spawns(&game, &[spawn(1, active.levels[0] as i32)], 1);
        // Supply a server-side assignment explicitly. No change to the installed pick weights.
        area.apply_monster_traits(&[MonsterTraits { herald_tier: 5, ..pack(1, false) }]);
        assert_eq!(area.st.units[0].stat(stat::LEVEL), 84);
        let data = LootData::load(&mut source).unwrap();
        let tcs = &data.tcs;
        let sunder = tcs.find("Sunder Charms").unwrap();
        let root = &tcs.classes[tcs.find("Act 5 (H) Herald C").unwrap()];
        let items = &tcs.classes[root.entries[0].item_class_id as usize];
        let pick = items.entries.iter().find(|e| e.item_class_id as usize == sunder).unwrap();
        area.st.units[0].seed = Seed::from_words(0, pick.cumulative_expansion as u32);
        area.st.loot = Some(Loot::new(Arc::new(data), 77));
        let mut quests = crate::quest::Quests::new(0, true, 2);
        quests.open_host = true;
        area.st.quests = Some(Box::new(quests));
        area.set_terror_zone(None, 0);
        area.with_ctx(|ctx| ctx.kill_monster_by(0, None, true));
        let drops = &area.st.loot.as_ref().unwrap().items;
        let charm = &drops[0].item;
        assert_eq!((charm.quality, charm.item_level), (quality::UNIQUE, 84));
        assert_eq!(charm.code.to_le_bytes(), *b"cm3 ");
        assert!([187, 189, 190, 191, 192, 193].into_iter().any(|id| mod_total(charm, id) == 300));
    }
}

#[test]
fn native_class_rules_read_exclusions_on_both_sides_of_the_expansion_marker() {
    use crate::data_source::DataSource;
    use crate::live_handoff::{ClassTables, LiveGame};

    let Some(paths) = std::env::var_os("D2_SERVER_TEST_DATA_D2R") else { return };
    for path in std::env::split_paths(&paths) {
        let mut data = DataSource::open_native_d2r(&path).unwrap();
        let tables = ClassTables::read(&mut data).unwrap();
        let game = LiveGame { difficulty: 2, expansion: true, multiplayer: true };
        assert!(!tables.rules(5, game).unwrap().class.cannot_herald);
        let excluded = tables.rules(68, game).unwrap();
        assert!(excluded.class.cannot_herald && !excluded.class.cannot_desecrate);
        for (id, blocked) in [(5, false), (366, true), (434, true), (435, false)] {
            let rules = tables.rules(id, game).unwrap();
            assert_eq!(rules.class.cannot_desecrate, blocked, "class {id} in {}", path.display());
            assert!(rules.states.valid(DESECRATED));
        }
    }
}

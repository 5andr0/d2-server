//! Exercise the installed skill and missile formulas through live casts.

use super::*;
use crate::path::CollisionMap;

const BOLT: i32 = 395;
const ENTROPY: i32 = 397;
const CHAINS: i32 = 399;
const AIM: (i32, i32) = (110, 100);

pub(super) fn field(combat: &CombatRules, positions: &[(i32, i32)]) -> Area {
    let mut client = placed_archer();
    client.room = Some(0);
    let game = Game { clients: vec![client], ..Default::default() };
    let zombies: Vec<_> = positions.iter().enumerate().map(|(i, &(x, y))| SpawnSpec {
        guid: ZOMBIE_GUID + i as u32, x, y, seed: (1, 2), room: 0, class: None, creation_level: None,
    }).collect();
    let mut map = CollisionMap::default();
    map.add_room(RoomGrid::new(80, 80, 80, 60, false));
    map.adjacent = vec![vec![0]];
    let mut rules = monster_rules(1, [200; 3]);
    rules.native_d2r = true;
    rules.class.flags2 |= 1 << crate::monster::tables::flag::IS_ATT;
    rules.states.flags.resize(232, 0);
    let mut area = Area::with_map(rules, vec![], &game, &[archer_spec()], &zombies, Default::default(), map);
    area.st.combat.rules = Some(combat.clone());
    area.st.combat.sorc.cursor.insert(0, AIM);
    area.st.combat.game_seed.set(Seed::from_initial(7));
    area.st.units[0].set(cstat::MANA, 100 << 8);
    area
}

pub(super) fn step(area: &mut Area, guid: u32) {
    area.st.frame += 1;
    area.with_ctx(|ctx| ctx.missile_step(guid));
}

fn magic(f: &Flight) -> (i32, i32) {
    (f.stat(cstat::MAGICMINDAM), f.stat(cstat::MAGICMAXDAM))
}

fn bolt(combat: &CombatRules) {
    let mut area = field(combat, &[AIM, (110, 102), (110, 107), (110, 98)]);
    area.st.combat.pal.unselectable.insert(4);
    area.st.combat.skill_levels.insert(0, [(BOLT, 1), (ENTROPY, 5), (CHAINS, 5)].into());
    assert_eq!(area.with_ctx(|ctx| ctx.can_use_skill(0, ENTROPY)), can_use::CANUSE_PASSIVE);
    assert!(skill_cast::apply_passive_skills(&mut area.st, 0).is_empty());
    assert!(area.st.units[0].state(combat.skills[ENTROPY as usize].passivestate as u32));
    let mut game = area.st.combat.game_seed.read();
    area.with_ctx(|ctx| ctx.spawn_missile_function(0, BOLT));
    let bolt = area.st.combat.missile_counter;
    let f = &area.st.combat.flights[&bolt];
    assert_eq!((f.missile, magic(f), &f.seed), (697, (384, 768), &game.fork()));
    let before = area.st.units[1].stat(stat::HITPOINTS);
    for _ in 0..50 {
        step(&mut area, bolt);
        if !area.st.combat.flights.contains_key(&bolt) {
            break;
        }
    }
    assert!(area.st.units[1].stat(stat::HITPOINTS) < before);
    let maker = bolt + 1;
    let f = &area.st.combat.flights[&maker];
    assert_eq!((f.missile, f.total, &f.seed), (736, 3, &game.fork()));
    step(&mut area, maker);
    assert_eq!(area.st.combat.missile_counter, maker);
    step(&mut area, maker);
    let cloud = maker + 1;
    let f = &area.st.combat.flights[&cloud];
    assert_eq!((f.missile, f.skill, f.total, f.radius), (705, BOLT, 75, 3));
    assert_eq!(magic(f), (6 << 8, 10 << 8));
    let mut seed = game.fork();
    assert_eq!(f.seed, seed);
    let hp = |a: &Area| [1usize, 2, 3, 4].map(|i| a.st.units[i].stat(stat::HITPOINTS));
    let mut expected = hp(&area);
    for elapsed in 0..75 {
        if elapsed % 25 == 0 {
            let damage = (6 << 8) + seed.draw_below(4 << 8) as i32;
            expected[0] -= damage;
            expected[1] -= damage;
        }
        step(&mut area, cloud);
        assert_eq!(hp(&area), expected);
        assert!(!area.st.units[1].state(STATE_JUSTHIT));
        if elapsed < 74 {
            assert_eq!(area.st.combat.flights[&cloud].seed, seed);
        }
    }
    assert!(!area.st.combat.flights.contains_key(&cloud));
    assert_eq!(area.st.combat.game_seed.read(), game);
}

fn chains(combat: &CombatRules) {
    let mut area = field(combat, &[(105, 103), (105, 105), (110, 102)]);
    area.st.combat.skill_levels.insert(0, [(CHAINS, 1), (ENTROPY, 10)].into());
    area.with_ctx(|ctx| ctx.spawn_missile_function(0, CHAINS));
    let maker = area.st.combat.missile_counter;
    assert_eq!(area.st.combat.flights[&maker].missile, 711);
    step(&mut area, maker);
    let chain = maker + 1;
    let f = &area.st.combat.flights[&chain];
    assert_eq!((f.missile, f.total, magic(f)), (712, 125, (6 << 8, 9 << 8)));
    for _ in 0..125 {
        step(&mut area, chain);
        if !area.st.combat.flights.contains_key(&chain) {
            break;
        }
    }
    let link_maker = chain + 1;
    assert_eq!(area.st.combat.flights[&link_maker].missile, 713);
    step(&mut area, link_maker);
    let link = link_maker + 1;
    let f = &area.st.combat.flights[&link];
    assert_eq!((f.missile, f.total, f.radius, cell(f.fixed)), (696, 100, 4, AIM));
    let mut seed = f.seed.clone();
    let damage = (5 << 8) + seed.draw_below(5 << 8) as i32;
    let hp = |a: &Area| [1usize, 2, 3].map(|i| a.st.units[i].stat(stat::HITPOINTS));
    let [a, b, c] = hp(&area);
    step(&mut area, link);
    assert_eq!(hp(&area), [a - damage, b, c - damage]);
    assert_eq!(area.st.combat.flights[&link].seed, seed);
    area.remove_player(0);
    step(&mut area, link);
    assert!(!area.st.combat.flights.contains_key(&link));
}

fn limits(combat: &CombatRules) {
    let mut area = field(combat, &[AIM]);
    area.st.rules.native_d2r = false;
    assert!(!area.with_ctx(|ctx| ctx.dispatch_srvdofunc(0, CHAINS, 1, 167)));
    area.st.rules.native_d2r = true;
    area.st.combat.sorc.cursor.insert(0, (141, 100));
    assert!(!area.with_ctx(|ctx| ctx.dispatch_srvdofunc(0, CHAINS, 1, 167)));
    assert!(area.st.combat.flights.is_empty());
    area.st.combat.sorc.cursor.insert(0, AIM);
    for _ in 0..6 {
        assert!(area.with_ctx(|ctx| ctx.dispatch_srvdofunc(0, CHAINS, 1, 167)));
    }
    assert_eq!(area.st.combat.flights.len(), 5);
    assert!(!area.st.combat.flights.contains_key(&1));
    for (level, radius, duration) in [(0, 2, 50), (4, 2, 70), (5, 3, 75), (9, 3, 95), (10, 4, 100), (25, 4, 150)] {
        area.st.combat.skill_levels.insert(0, [(ENTROPY, level)].into());
        let args = skill_sor::missile_args(705, BOLT, 1, Some(AIM), AIM);
        let guid = area.with_ctx(|ctx| ctx.creating_missile(0, &args)).unwrap();
        let f = &area.st.combat.flights[&guid];
        assert_eq!((f.radius, f.total, magic(f)), (radius, duration, (3 << 8, 5 << 8)));
    }
}

fn overlapping_clouds(combat: &CombatRules) {
    let mut area = field(combat, &[AIM]);
    let hp = |a: &Area| a.st.units[1].stat(stat::HITPOINTS);
    let mut expected = hp(&area);
    // Two Bolt clouds overlap. Chains gets its own delay on the same target.
    for (id, skill, blocked) in [(705, BOLT, false), (705, BOLT, true), (696, CHAINS, false)] {
        let args = skill_sor::missile_args(id, skill, 1, Some(AIM), AIM);
        let guid = area.with_ctx(|ctx| ctx.creating_missile(0, &args)).unwrap();
        let f = &area.st.combat.flights[&guid];
        let mut seed = f.seed.clone();
        let (lo, hi) = magic(f);
        let damage = lo + seed.draw_below(hi - lo) as i32;
        if !blocked {
            expected -= damage;
        }
        step(&mut area, guid);
        assert_eq!(hp(&area), expected);
        assert_eq!(area.st.combat.flights[&guid].seed, seed);
    }
}

#[test]
#[ignore = "requires D2_SERVER_TEST_DATA and native D2_SERVER_TEST_DATA_D2R"]
fn installed_miasma_casts() {
    for path in ["D2_SERVER_TEST_DATA_D2R", "D2_SERVER_TEST_DATA_D2R_INSTALL"]
        .into_iter()
        .filter_map(env::var_os)
        .flat_map(|paths| env::split_paths(&paths).collect::<Vec<_>>())
    {
        let mut data = crate::data_source::DataSource::open_native_d2r(&path).unwrap();
        let (combat, _) = crate::world::generated::installed_combat_rules(&mut data, 0).unwrap();
        bolt(&combat);
        chains(&combat);
        limits(&combat);
        overlapping_clouds(&combat);
    }
}

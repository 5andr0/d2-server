use super::*;
use crate::item::{
    generate::{flag, mode as item_mode, stat as item_stat},
    ground::{Loot, LootData},
};
use crate::monster::live::combat::{summon::ITEMFLAG_MONSTER, tests::installed_combat_rules};
use crate::seed::streams::UnitType;
use crate::unit_guids::UnitGuids;

#[test]
#[ignore = "requires installed data via D2_SERVER_TEST_DATA"]
fn live_creation_uses_the_unscaled_level_and_hides_equipment_on_every_reveal() {
    let data = installed();
    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").unwrap());
    let mut archives = DataSource::open_legacy(&root, true).unwrap();
    let items = std::sync::Arc::new(LootData::load(&mut archives).unwrap());
    let equip = archives.read(r"data\global\excel\monequip.bin").unwrap().unwrap().bytes;
    let game = Game { clients: vec![client(0, (100, 100))], ..Default::default() };
    for (class, level) in [(267, 17), (234, 41)] {
        let row = equip[4..].chunks_exact(0x1c).find(|r| i32::from(i16::from_le_bytes([r[0], r[1]])) == class).unwrap();
        assert_ne!(row[4], 0);
        let slots = row[0x14..0x17].iter().take_while(|&&loc| (1..=10).contains(&loc)).count();
        assert!(slots > 0);
        for difficulty in 0..=2 {
            for expansion in [false, true] {
                let rules = data.rules(class, LiveGame { difficulty, expansion, ..EXPANSION });
                let d = usize::from(difficulty);
                let combat = installed_combat_rules();
                let item_level = if expansion && d > 0 && rules.class.flags[0] & 0x44 == 0 {
                    i32::from(combat.sorc.level_mon_lvl[level as usize][1][d])
                } else {
                    i32::from(rules.class.level[d])
                };
                let mut seed = Seed::from_words(0x7954_eb09, 0x2468_ace1);
                let spawn = SpawnSpec { guid: 32, x: 104, y: 100, seed: seed.words(), room: ROOM, class: Some(class), creation_level: None };
                let components = &rules.class.components;
                let field = MonsterRegion::default().initialize_spawn_count(class, components, &mut seed);
                crate::monster::components::roll_component_appearance(field.as_ref(), components, class, &mut seed);
                seed.draw(); // HP
                if let Some(props) = &rules.class.mon_props {
                    props.roll(d, &mut seed, |_, _, _| {});
                }
                let slot = (seed.draw() % slots as u32) as usize;
                let at = 8 + 4 * slot;
                let code = u32::from_le_bytes(row[at..at + 4].try_into().unwrap());
                let mut area = Area::new(rules, &game, &[player_spec(0)], &[]);
                area.set_rooms([(ROOM, LiveRoom {
                    rect: RECT, near: vec![ROOM], seed: Seed::initial_default(), town: false,
                    los_draw: false, level, populated: true,
                })]);
                area.set_monstats(data.table(), data.spawn_rows());
                area.st.combat.rules = Some(combat);
                let guids = UnitGuids::default();
                guids.set(UnitType::Item, 70);
                let mut loot = Loot::new(items.clone(), 7);
                loot.guids = Some(guids.clone());
                area.st.combat.game_seed = loot.rng.share_game();
                let mut stream = loot.rng.game();
                let seeds = (stream.draw(), stream.draw());
                area.st.loot = Some(loot);
                area.add_spawns(&game, &[spawn], 1);
                let unit = &area.st.units[1];
                assert_eq!(unit.seed, seed);
                assert_eq!(unit.ai.as_ref().unwrap().seed, seed);
                let mut bare = unit.clone();
                bare.item_stats.clear();
                let (&key, &bonus) = unit.item_stats.iter().find(|(_, value)| **value != 0).expect("equipped bonus");
                let stat = key.rotate_left(16);
                assert_eq!(unit.stat(stat), bare.stat(stat).wrapping_add(bonus));
                let request = area.st.combat.summon.items[&1][0];
                let quality = i32::from(row[0x17 + slot]);
                assert_eq!(request.quality, if quality < 8 { quality } else { 0 });
                let worn = &area.st.combat.summon.equipment[&1];
                assert_eq!(worn.len(), 1);
                let item = &worn[0];
                assert_eq!((item.guid, item.init_seed, item.mod_seed), (71, seeds.0, seeds.1));
                assert_eq!((item.code, item.body_loc, item.item_level), (code, row[0x14 + slot], item_level.max(1)));
                assert_eq!(item.mode, item_mode::EQUIPMENT);
                let required = flag::IDENTIFIED | ITEMFLAG_MONSTER;
                assert_eq!(item.flags & required, required);
                assert_eq!(item.stat(item_stat::DURABILITY), item.stat(item_stat::MAXDURABILITY));
                for _ in 0..2 {
                    let packets = area.init_unit_packets(&game, 0, 1);
                    assert!(!packets.is_empty());
                    assert!(packets.iter().all(|p| !matches!(p[0], 0x9c | 0x9d)));
                }
                assert_eq!(area.st.combat.summon.equipment[&1].len(), 1);
                assert_eq!(guids.last(UnitType::Item), 71);
                let loot = area.st.loot.as_mut().unwrap();
                assert!(loot.items.is_empty());
                assert_eq!(loot.rng.game(), stream);
                assert_eq!(loot.create_item_unit(), (72, stream.fork(), stream.fork()));
                assert_eq!(loot.rng.game(), stream);
            }
        }
    }
}

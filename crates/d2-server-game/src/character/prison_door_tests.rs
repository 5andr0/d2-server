//! Place the prison doors from the generated wall tiles after loading the creator's save.

use d2_save::{save_header::checksum, save_sections::QUEST_OFF};

use super::super::{
    live_quest_view,
    quest_admission_tests::{admit, load_at, save},
};
use super::{LiveWorld, quest_timer_tests::populate};
use crate::{
    character::PreparedCharacterTables,
    data_source::{DataKind, DataRoot},
    egress::frame::NO_PARTY,
    monster::ai::{UNIT_MONSTER, mode},
    path::COLLIDE_MONSTER,
    preset_resources::{
        act1_town::moor_border::room_population::{MONSTER, PRISON_DOOR, QuestObjectView, SpawnSource},
        act45::FRIGID_HIGHLANDS,
    },
    quest::{Quests, int, qs, real, session::{JoiningPlayer, player_join_game}, set},
    seed::Seed,
};

#[test]
fn prison_door_mode_uses_the_first_join_and_defaults_to_intact_without_rescue() {
    let mut quests = Quests::new(7, true, 0);
    let mut seed = Seed::from_words(1, 666);
    for client in 0..2 {
        let mut record = [0; 48];
        if client == 0 {
            set(&mut record, real::RESCUE, qs::FINISHED_PREVIOUS);
        }
        let player = JoiningPlayer {
            client, guid: client as u32 + 1, class: 0, party: NO_PARTY, record, spoken: 0, intro2: 0,
        };
        player_join_game(&mut quests, player, 0, &mut seed);
    }
    let index = quests.find(int::RESCUE).unwrap();
    // The introduction check is independent of the active flag.
    quests.list[index].active = true;
    let mut view = QuestObjectView::default();
    live_quest_view::pull(&mut view, &quests);
    assert!(!view.act45.a5q2_not_intro);
    quests.list.remove(index);
    live_quest_view::pull(&mut view, &quests);
    assert!(!view.act45.a5q2_present);
    assert!(view.act45.a5q2_not_intro);
}

fn check_doors(world: &LiveWorld, retired: bool) {
    const CORPSE: u16 = 0x8000;
    let act = &world.act_slot(4).world;
    let expected = if retired { mode::DEAD } else { mode::NEUTRAL };
    let mut count = 0;
    for (room, entry) in act.rooms.iter().enumerate() {
        if entry.level != FRIGID_HIGHLANDS {
            continue;
        }
        for &[kind, class, original, x, y] in act.population.tile_units(room) {
            if (kind, class) != (MONSTER, PRISON_DOOR) {
                continue;
            }
            count += 1;
            assert_eq!(original, mode::NEUTRAL as i32);
            let pos = [entry.origin[0] * 5 + x - 1, entry.origin[1] * 5 + y];
            let door = act.population.units.iter().find(|u| {
                u.kind == MONSTER && u.class == PRISON_DOOR && u.room == room && u.position == pos
            }).expect("door one subtile west of the generated marker");
            assert_eq!(door.mode, expected as i32);
            assert_eq!(door.monster.as_ref().unwrap().source, SpawnSource::Preset);
            assert!(door.resurrect);
            let live = world.area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == door.guid as u32).unwrap();
            assert_eq!((live.class_id, live.pos, live.mode), (PRISON_DOOR, (pos[0], pos[1]), expected));
            let cell = world.area.map().cell(Some(act.global_room(room)), pos[0], pos[1]).unwrap();
            assert_eq!(cell & (COLLIDE_MONSTER | CORPSE), if retired { CORPSE } else { COLLIDE_MONSTER });
        }
    }
    assert_eq!(count, 3);
    assert_eq!(world.area.st.units.iter().filter(|u| u.kind == UNIT_MONSTER && u.class_id == PRISON_DOOR).count(), count);
}

fn generated_doors(root: DataRoot) {
    let tables = PreparedCharacterTables::read(&mut root.open(true).unwrap()).unwrap();
    let template = save(&tables, "Rescuer", b"JM\0\0");
    for (difficulty, seed) in [(0u8, 3), (1, 1), (2, 2)] {
        for retired in [false, true] {
            let mut bytes = template.clone();
            bytes[0x25] = 10; // Unlock all three difficulties.
            bytes[0xa8 + usize::from(difficulty)] = 0x84; // Start in Harrogath.
            // Give the other banks the opposite result to catch reading the wrong difficulty.
            for bank in 0..3 {
                let offset = QUEST_OFF + 2 * (bank * 48 + usize::from(real::RESCUE));
                let completed = if bank == usize::from(difficulty) { retired } else { !retired };
                let word = u16::from(completed) << qs::COMPLETED;
                bytes[offset..offset + 2].copy_from_slice(&word.to_le_bytes());
            }
            let sum = checksum(&bytes);
            bytes[12..16].copy_from_slice(&sum.to_le_bytes());
            let (_, player) = load_at(&tables, "Rescuer", &bytes, 1, difficulty);
            let mut world = LiveWorld::create(&root, &player, seed).unwrap();
            admit(&mut world, &player);
            assert_eq!(world.area.quests().unwrap().quest(int::RESCUE).not_intro, !retired);
            populate(&mut world, 4, FRIGID_HIGHLANDS);
            check_doors(&world, retired);
        }
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn generated_prison_doors_follow_the_loaded_rescue_record_on_all_difficulties() {
    generated_doors(DataRoot::legacy(std::env::var_os("D2_SERVER_TEST_DATA").unwrap()));
}

#[test]
#[ignore = "requires converted data via D2_SERVER_TEST_DATA_D2R"]
fn generated_prison_doors_follow_the_loaded_rescue_record_with_d2r_data() {
    let Some(paths) = std::env::var_os("D2_SERVER_TEST_DATA_D2R") else { return };
    for path in std::env::split_paths(&paths).filter(|path| !path.as_os_str().is_empty()) {
        eprintln!("{}", path.display());
        generated_doors(DataRoot::new(DataKind::D2r, path));
    }
}

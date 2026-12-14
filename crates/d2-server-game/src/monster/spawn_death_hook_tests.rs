//! Monster creation and death effects in one TCP session with an observer.

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

use d2_gs::monsters;

use super::summon_tests::{Step, session_with};
use super::{Area, UnitId};
use crate::monster::live::combat::summon::{SummonEvent, montype};
use crate::monster::live::combat::umod::ustat;
use crate::monster::live::{Event, MonsterTraits};
use crate::preset_resources::act1_town::moor_border::room_population::PopulationHook;

static TRAITS: OnceLock<Vec<MonsterTraits>> = OnceLock::new();
static UNITS: Mutex<BTreeMap<u32, UnitId>> = Mutex::new(BTreeMap::new());
/// The Summoner's creation-frame flag and the 0x57 its update would carry.
static SUMMONER_ENCHANTS: Mutex<Option<(bool, Vec<u8>)>> = Mutex::new(None);

const HORDE: u32 = 0x40;
const RADAMENT: u32 = 0x41;
const MEPHISTO: u32 = 0x42;
const UBERS: [u32; 3] = [0x43, 0x44, 0x45];
const SUMMONER: u32 = 0x46;
const ANCIENT: u32 = 0x47;
const WORM_HOST: u32 = 0x20;
/// Guids the setup lowers to one point of life.
const LOW: [u32; 7] = [HORDE, RADAMENT, MEPHISTO, UBERS[0], UBERS[1], UBERS[2], WORM_HOST];

fn arms(area: &mut Area) {
    let traits = TRAITS.get().expect("traits");
    area.apply_monster_traits(traits);
    let mut units = UNITS.lock().unwrap();
    for (k, u) in area.st.units.iter_mut().enumerate() {
        if u.kind != crate::monster::ai::UNIT_MONSTER {
            continue;
        }
        if LOW.contains(&u.guid) {
            u.set(ustat::HITPOINTS, 1 << 8);
        }
        units.insert(u.guid, k as UnitId);
    }
    // The hook sets the update flag in the creation frame; the clients of this session log on
    // after it, so the packet the update would carry is read here.
    let id = units[&SUMMONER] as usize;
    *SUMMONER_ENCHANTS.lock().unwrap() = Some((area.st.units[id].send_enchants, area.npc_enchants_packet(id)));
}

/// Use Teeth to trigger resurrection, boss death missiles, Uber loot and worm spawning. Force the
/// resurrection roll through the fixture's AI parameter. Check Talic's equipment and the
/// Summoner's creation update during setup because clients join after that frame.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn death_effects_and_hooks_over_tcp() {
    use super::MissileEvent;
    use crate::monster::ai::mode;
    use Step::*;
    let installed = super::mon_skill_tests::installed_rules;
    let mut horde = installed(436);
    horde.ai.aip[7] = [100; 3];
    // Leave the corpse for the Horde's own resurrection timer. Radament could
    // otherwise raise it in Neutral before the timer calls the skill.
    let mut radament = installed(229);
    radament.ai.aip[1] = [0; 3];
    // The Uber bosses only have to die here: they take the idle think, so the minions their
    // own thinks spawn do not stand in the teeth's way (`live_ai_uber_tests` covers those).
    let idle = crate::monster::ai::ported_general_rows()
        .find(|&(_, name, _)| name == "ThinkIdle")
        .map(|(index, _, _)| index as i16)
        .expect("ThinkIdle in the general AI table");
    let uber = |class: i32| {
        let mut rules = installed(class);
        rules.ai.ai = idle;
        rules
    };
    let others = vec![
        (HORDE, 108, 100, horde),
        (RADAMENT, 100, 108, radament),
        (MEPHISTO, 92, 100, installed(242)),
        (UBERS[0], 100, 92, uber(704)),
        (UBERS[1], 106, 106, uber(705)),
        (UBERS[2], 106, 94, uber(709)),
        (SUMMONER, 112, 88, installed(250)),
        (ANCIENT, 88, 112, installed(540)),
    ];
    let traits = vec![
        MonsterTraits { guid: HORDE, umods: vec![34], ..Default::default() },
        // Bosses receive special death modifier 0x16 at creation.
        MonsterTraits { guid: RADAMENT, umods: vec![0x16], ..Default::default() },
        MonsterTraits { guid: MEPHISTO, umods: vec![0x16], ..Default::default() },
        MonsterTraits { guid: UBERS[0], umods: vec![0x16], ..Default::default() },
        MonsterTraits { guid: UBERS[1], umods: vec![0x16], ..Default::default() },
        MonsterTraits { guid: UBERS[2], umods: vec![0x16], ..Default::default() },
        MonsterTraits { guid: SUMMONER, hooks: vec![PopulationHook::Summoner], ..Default::default() },
        MonsterTraits { guid: ANCIENT, hooks: vec![PopulationHook::EquipFromClassTable], ..Default::default() },
        MonsterTraits { guid: WORM_HOST, monster_type: montype::UNIQUE, umods: vec![40], ..Default::default() },
    ];
    TRAITS.set(traits).unwrap();
    let mut steps: Vec<Step> = UBERS.iter().map(|&g| Unit(67, g)).collect();
    // Allow another shot at Uber Baal if hit recovery interrupts casting. Kill Radament last
    // because its death also kills nearby monsters.
    steps.extend([Unit(67, MEPHISTO), Unit(67, HORDE), Unit(67, WORM_HOST), Unit(67, UBERS[2]), Unit(67, RADAMENT)]);
    steps.extend([Wait; 12]);
    let ground = vec![(*b"hp1 ", 120, 120, 0, None)];
    let run = session_with(2, b"Necro", &steps, &[(WORM_HOST, 104, 112)], 400, ground, arms, others);
    let units = UNITS.lock().unwrap().clone();
    let unit = |guid: u32| units[&guid];
    let mut fails = Vec::new();

    let died = |u: UnitId| run.report.events.iter().find_map(|e| if let Event::Mode { frame, unit, mode: 0 } = e { (*unit == u).then_some(*frame) } else { None });
    let launched = |u: UnitId, missile: usize| -> Vec<u32> {
        run.report.missiles.iter().filter_map(|e| if let MissileEvent::Launch { frame, owner, missile: m, .. } = e { (*owner == u && *m == missile).then_some(*frame) } else { None }).collect()
    };

    // SelfResurrect: Death, then S1 with full life at the end.
    match died(unit(HORDE)) {
        None => fails.push("the Reanimated Horde never died".into()),
        Some(death) => {
            let s1 = run.report.events.iter().any(|e| matches!(e, Event::Mode { frame, unit: u, mode: mode::SKILL1 } if *u == unit(HORDE) && *frame > death));
            let end = run.report.monsters.iter().find(|m| m.0 == HORDE).copied();
            if !s1 || !end.is_some_and(|(_, m, hp, max)| m != mode::DEAD && m != mode::DEATH && hp == max && hp > 0) {
                fails.push(format!("horde: S1 after death {s1}, end {end:?}"));
            }
        }
    }
    // Boss death missiles.
    for (guid, missile) in [(RADAMENT, 347usize), (MEPHISTO, 299)] {
        match died(unit(guid)) {
            None => fails.push(format!("{guid:#x} never died")),
            Some(death) => {
                let frames = launched(unit(guid), missile);
                if frames.len() != 1 || frames[0] < death {
                    fails.push(format!("{guid:#x}: missile {missile} at {frames:?}, death {death}"));
                }
            }
        }
    }
    // Uber Tristram drops.
    let data = super::inventory_moves::loot_data();
    let tables = &data.tables;
    let class = |code: &[u8; 4]| tables.class_from_code(u32::from_le_bytes(*code)).expect("item code");
    let ubers_dead = UBERS.iter().all(|&g| died(unit(g)).is_some());
    let quality = |guid: u32| run.report.ground_qualities.iter().find(|q| q.0 == guid).map_or(-1, |q| q.1);
    // The torch is a unique 'cm2 '; a monster's treasure class can drop a plain one beside it.
    let torches = run.report.ground_items.iter().filter(|i| i.1 == class(b"cm2 ") && quality(i.0) == crate::item::drop::quality::UNIQUE).count();
    let standards = run.report.ground_items.iter().filter(|i| i.1 == class(b"std ")).count();
    let players = 3;
    if !ubers_dead || torches != 1 || standards != players {
        fails.push(format!("ubers dead {ubers_dead}: torches {torches}, standards {standards} (want 1, {players})"));
    }
    // Check the Summoner's 0x57 enchantment update on the creation frame.
    let summoner_57 = SUMMONER_ENCHANTS.lock().unwrap().clone();
    let want_57 = summoner_57.as_ref().is_some_and(|(flag, p)| *flag && p.len() == 14 && p[0] == 0x57 && p[1..5] == SUMMONER.to_le_bytes() && p[5] == 1);
    if !want_57 {
        fails.push(format!("summoner 0x57 at creation: {summoner_57:x?}"));
    }
    // Talic's equipment.
    let equipped: Vec<(u8, [u8; 4], i32)> = run
        .report
        .summon_log
        .iter()
        .filter_map(|e| if let SummonEvent::Equip { unit: u, item, .. } = e { (*u == unit(ANCIENT)).then_some((item.loc, item.code.to_le_bytes(), item.quality)) } else { None })
        .collect();
    let want = vec![(4u8, *b"bsd ", 4), (5, *b"tow ", 4), (3, *b"fld ", 4), (9, *b"hbt ", 4)];
    if equipped != want {
        fails.push(format!("talic equipment {equipped:?}, want {want:?}"));
    }
    // The worm.
    let worm = run.observer.iter().any(|p| matches!(monsters::decode(p).ok().flatten().map(|d| d.0), Some(monsters::MonsterPacket::Assign(a)) if a.class.0 == 0x227));
    if died(unit(WORM_HOST)).is_none() || !worm {
        fails.push(format!("worm host died {:?}, worm 0xAC on the observer {worm}", died(unit(WORM_HOST))));
    }
    let unported = super::unported(&run.report);
    eprintln!("unported {unported:#?}");
    assert!(fails.is_empty(), "{}\n{}", fails.join("\n"), super::summon_tests::diag(&run));
}

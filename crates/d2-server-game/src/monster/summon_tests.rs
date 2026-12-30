//! Summon ownership, persistence, combat, equipment and observer packets.

use super::*;

use std::collections::{BTreeMap, BTreeSet};

use d2_gs::monsters::{self as wire, MonsterPacket};

use super::summon::{SummonEvent, SummonItem, montype};
use crate::monster::ai::UNIT_MONSTER;
use crate::monster::live::EVENT_AI_THINK;
use crate::unit_timers::TimerFamily;

const CASTER: UnitId = 0;

/// Prints the Bone Spirit rows (skill 93 and its missiles) and the MonStats AI and skills of the
/// summon classes.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn dump_installed_summon_rows() {
    let rules = &shared().rules;
    let row = &rules.skills[93];
    println!("skill 93 {row:?}");
    for id in row.srvmissile {
        if id >= 0 {
            println!("missile {id} {:?}", rules.missiles.get(id as usize));
        }
    }
    for skill in [261usize, 262, 271, 272, 276, 257, 268, 279, 70, 80, 75, 90] {
        let r = &rules.skills[skill];
        let class = r.summon;
        let Some(c) = summon_classes().rules.iter().find(|c| c.class.id == class) else { continue };
        println!("skill {skill} class {class} ai {} skills {:?} sk_mode {:?} sk_lvl {:?} sumskill {:?}", c.ai.ai, c.ai.skills, c.ai.sk_mode, c.ai.sk_lvl, r.sumskill);
        for &s in c.ai.skills.iter().filter(|&&s| s >= 0) {
            {
                let k = &rules.skills[s as usize];
                println!("  monster skill {s}: srvstfunc {} srvdofunc {} srvmissile {:?} anim {} calc3 {}", k.srvstfunc, k.srvdofunc, k.srvmissile, k.anim, k.calc[3]);
            }
        }
    }
}

// Collision distance calculations.

/// Subtract both half-sizes per axis and floor at zero before adding the longer distance to half
/// the shorter.
#[test]
fn guided_missile_collision_distance_vectors() {
    use super::skill_nec::missile_collision_distance as d;
    assert_eq!(d((100, 100), 1, (110, 100), 2), 9);
    assert_eq!(d((100, 100), 1, (103, 104), 2), 4);
    assert_eq!(d((100, 100), 1, (101, 100), 2), 0);
    assert_eq!(d((100, 100), 3, (100, 130), 3), 28);
}

// Area checks using installed tables.

/// Idle zombie with configurable life and installed state flags.
fn fixture_rules(hp: i16) -> Rules {
    let mut rules = monster_rules(0, [hp; 3]);
    rules.states = super::sorc::installed_states().clone();
    rules.class.mdt[0] |= 4;
    rules.ai.mdt[0] |= 4;
    rules.class.flags[2] |= 1;
    rules.class.flags2 |= (1 << 7) | (1 << 8) | (1 << 9);
    rules
}

/// The caster (unit 0, `class`) at (100, 100) with the skills of `levels`, mana 50000, no
/// weapon, and fixture zombies (guids 0x20..) at `zombies`.
pub(super) fn class_area(class: i32, levels: &[(i32, i32)], hp: i16, zombies: &[(i32, i32)]) -> (Area, Vec<UnitId>) {
    let mut client = archer_client(0xFFFF, 0).client;
    client.class = class as u8;
    let game = crate::egress::frame::Game { clients: vec![client], ..Default::default() };
    let spawns: Vec<SpawnSpec> = zombies
        .iter()
        .enumerate()
        .map(|(k, &(x, y))| SpawnSpec { guid: ZOMBIE_GUID + k as u32, x, y, seed: (0x1357 + k as u32, 666), room: 1, class: None, creation_level: None })
        .collect();
    let mut area = Area::new(fixture_rules(hp), &game, &[archer_spec()], &spawns);
    let i = shared();
    area.st.combat.rules = Some(i.rules.clone());
    area.st.units[CASTER as usize].class = class;
    area.st.units[CASTER as usize].room = Some(1);
    area.st.units[CASTER as usize].set(cstat::MANA, 50_000);
    area.st.combat.arms.insert(CASTER, ctables::arms(&i.anim, class, None, None));
    area.st.combat.game_seed = crate::seed::streams::GameStream::new(Seed::from_words(0, 7));
    area.st.combat.skill_levels.insert(CASTER, levels.iter().copied().collect());
    area.st.combat.level_id = 2;
    let ids = (0..zombies.len())
        .map(|k| area.st.units.iter().position(|u| u.kind == UNIT_MONSTER && u.guid == ZOMBIE_GUID + k as u32).unwrap() as UnitId)
        .collect();
    (area, ids)
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn sentry_reveal_sends_only_the_inherited_skill_before_states() {
    use d2_gs::d2gs_messages::ServerMessage;

    let game = crate::egress::frame::Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() };
    for (trap, class, inherited, rank) in [(261, 411, 256, 7), (272, 415, 262, 4), (261, 411, 256, 0)] {
        let (mut area, _) = class_area(6, &[(trap, 1), (inherited, rank)], 10, &[]);
        area.st.combat.sorc.cursor.insert(CASTER, (104, 100));
        area.with_ctx(|ctx| ctx.ass_do(CASTER, trap, 1));
        let pets = spawned(&area, class);
        assert_eq!(pets.len(), 1, "trap {trap} should summon class {class}");
        let pet = pets[0] as usize;
        let guid = area.st.units[pet].guid;
        area.st.units[pet].set(cstat::ITEM_ALLSKILLS, 2);
        let packets = area.init_unit_packets(&game, 0, pet);
        assert_eq!(packets[0][0], 0xAC);
        if rank == 0 {
            assert_eq!(packets[1][0], 0xAA, "a bonus alone does not grant the skill");
            continue;
        }
        let ServerMessage::ItemOskill(msg) = ServerMessage::decode(&packets[1]).unwrap() else { panic!("missing skill for {class}") };
        assert_eq!((msg.unit_type, msg.unit_id, msg.remove), (UNIT_MONSTER as u8, guid, 0));
        assert_eq!((msg.skill, msg.level, msg.bonus_level), (inherited as u16, rank as u8, 2));
        assert_eq!(packets[2][0], 0xAA);
    }
}

fn nec_levels(extra: &[(i32, i32)]) -> Vec<(i32, i32)> {
    let mut levels: BTreeMap<i32, i32> = (66..=95).map(|s| (s, 1)).collect();
    levels.extend(extra.iter().copied());
    levels.into_iter().collect()
}

/// The start function (when the row has one), then the do function on success.
fn nec_on(area: &mut Area, skill: i32, target: Option<UnitId>, at: (i32, i32)) -> bool {
    area.st.units[CASTER as usize].target = target;
    area.st.combat.sorc.cursor.insert(CASTER, at);
    let has_start = shared().rules.skills[skill as usize].srvstfunc != 0;
    let ok = !has_start || area.with_ctx(|ctx| ctx.nec_start(CASTER, skill, 1));
    if ok {
        area.with_ctx(|ctx| ctx.nec_do(CASTER, skill, 1));
    }
    ok
}

fn kill(area: &mut Area, unit: UnitId) {
    area.with_ctx(|ctx| ctx.kill_monster_by(unit, Some(CASTER), false));
    area.st.units[unit as usize].mode = mode::DEAD;
}

fn spawned(area: &Area, class: i32) -> Vec<UnitId> {
    area.st.combat.summon.log.iter().filter_map(|e| if let SummonEvent::Spawn { class: c, unit, .. } = e { (*c == class).then_some(*unit) } else { None }).collect()
}

fn unported_area(area: &Area) -> Vec<&'static str> {
    area.st.events.iter().filter_map(|e| if let Event::Unported { what, .. } = e { Some(*what) } else { None }).collect()
}

/// Both summons start in Amazon form. Only the Decoy keeps that form through death.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn recast_uses_the_surviving_form_for_decoy_and_valkyrie_death() {
    use crate::monster::anim::EVENT_END_ANIM;

    for (skill, form, animation) in [(28, Some(0), "AMDTHTH"), (32, None, "VKDTHTH")] {
        let (mut area, _) = class_area(0, &[(skill, 1)], 20, &[]);
        let row = &shared().rules.skills[skill as usize];
        let cast = |area: &mut Area, x| {
            area.st.combat.sorc.cursor.insert(CASTER, (x, 100));
            assert!(area.with_ctx(|ctx| ctx.dispatch_srvdofunc(CASTER, skill, 1, row.srvdofunc)));
        };
        cast(&mut area, 104);
        let old = spawned(&area, row.summon)[0];
        assert_eq!(area.with_ctx(|ctx| ctx.mon_player_form(old)), Some(0));
        cast(&mut area, 108);
        assert_eq!(area.with_ctx(|ctx| ctx.mon_player_form(old)), form);
        let death = shared().anim.record(animation).unwrap();
        let end = area.st.frame + (death.frames << 8).div_ceil(death.speed as u32);
        let unit = &area.st.units[old as usize];
        assert_eq!(unit.mode, mode::DEATH);
        assert_eq!(unit.anim.record.name, death.name);
        assert_eq!(area.timers.pending_frame(TimerFamily::Monster, &old, EVENT_END_ANIM), end as i32);

        area.clear_update_data();
        area.st.frame = end;
        area.dispatch_timer_families(end as i32, &[TimerFamily::Monster]);
        let corpse = &area.st.units[old as usize];
        assert_eq!(corpse.mode, mode::DEAD);
        assert!(corpse.do_update);
    }
}

/// A pack leader owns itself and tracks minions newest first. Check AI ownership, type bits and
/// modifier order after population.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn world_traits_set_the_type_umods_and_minion_links() {
    use crate::monster::live::MonsterTraits;
    let (mut area, z) = class_area(2, &nec_levels(&[]), 20, &[(110, 100), (111, 100), (112, 100)]);
    let g = |k: usize| ZOMBIE_GUID + k as u32;
    area.apply_monster_traits(&[
        MonsterTraits { guid: g(0), monster_type: montype::UNIQUE | 1, umods: vec![5, 8], owner: Some((g(0), true, true)), listed_by: None, ai_owner: None, map_ai: None, resurrect: false, ..Default::default() },
        MonsterTraits { guid: g(1), monster_type: montype::MINION, umods: Vec::new(), owner: Some((g(0), false, false)), listed_by: Some(g(0)), ai_owner: None, map_ai: None, resurrect: false, ..Default::default() },
        MonsterTraits { guid: g(2), monster_type: montype::CHAMPION, umods: Vec::new(), owner: Some((g(0), false, false)), listed_by: Some(g(0)), ai_owner: Some(g(0)), map_ai: None, resurrect: false, ..Default::default() },
    ]);
    let mut fails = Vec::new();
    let types = |area: &mut Area, unit: UnitId| [2u16, 4, 8, 16].map(|m| area.with_ctx(|ctx| ctx.check_monster_type(unit, m)));
    for (unit, want) in [(z[0], [false, false, true, false]), (z[1], [false, false, false, true]), (z[2], [false, true, false, false])] {
        let got = types(&mut area, unit);
        if got != want {
            fails.push(format!("unit {unit}: types {got:?} want {want:?}"));
        }
    }
    if area.st.combat.summon.umods.get(&z[0]) != Some(&vec![5, 8]) || area.st.combat.summon.umods.contains_key(&z[1]) {
        fails.push(format!("umods {:?}", area.st.combat.summon.umods));
    }
    if area.st.combat.summon.minions.get(&z[0]) != Some(&vec![g(2), g(1)]) {
        fails.push(format!("list {:?}", area.st.combat.summon.minions));
    }
    let ai = |unit: UnitId| area.st.units[unit as usize].ai.as_ref().map(|a| (a.ai.owner_ex_guid, a.ai.flags as u16 & 3));
    for (unit, want) in [(z[0], (g(0), 3)), (z[1], (g(0), 0)), (z[2], (g(0), 0))] {
        if ai(unit) != Some(want) {
            fails.push(format!("unit {unit}: owner and AI flags {:?} want {want:?}", ai(unit)));
        }
    }
    // Boss minions also record the leader as AI owner.
    let ai_owner = |unit: UnitId| area.st.units[unit as usize].ai.as_ref().map(|a| a.ai.owner_guid);
    if ai_owner(z[2]) != Some(g(0)) || ai_owner(z[1]) == Some(g(0)) {
        fails.push(format!("AI owners {:?} {:?}", ai_owner(z[1]), ai_owner(z[2])));
    }
    assert!(fails.is_empty(), "{}", fails.join("
"));
}

/// When the first argument is set, NPCs save command 10 arguments in place of reward flags.
/// Restore both arguments, clear the third and transfer map AI back to the unit.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn npc_records_keep_command_ten_and_the_map_ai() {
    use crate::monster::live::inactive::SaveRules;
    let (mut area, z) = class_area(2, &nec_levels(&[]), 20, &[(110, 100), (111, 100)]);
    area.st.rules.class.flags[1] |= 1;
    let path = vec![(1, 120, 104), (2, 126, 110), (1, 118, 96)];
    area.set_map_ai(z[0], path.clone());
    *area.st.ai.cmd_if_not_exists(z[0], 10) = [10, 7, 9, 5, 0];
    area.set_map_ai(z[1], vec![(1, 130, 100)]);
    let rules = SaveRules { save_monsters: true, restore: 1 };
    let mut fails = Vec::new();
    let mut records = Vec::new();
    for &unit in &z {
        let record = area.save_or_free_monster(unit, &rules, &mut || 0).expect("saved");
        if area.st.ai.map_ai_of(unit).is_some() || !area.st.ai.commands(unit).is_empty() {
            fails.push(format!("unit {unit}: AI left after the free"));
        }
        records.push(record);
    }
    let words: Vec<_> = records.iter().map(|r| (r.ai_argument, r.ai_argument2, r.map_ai.clone())).collect();
    if words != [(7, 9, Some(path.clone())), (0, 0, Some(vec![(1, 130, 100)]))] {
        fails.push(format!("records {words:?}"));
    }
    let spawns: Vec<SpawnSpec> = records
        .iter()
        .map(|r| SpawnSpec { guid: r.guid, x: r.pos.0, y: r.pos.1, seed: (0x2468, 666), room: 1, class: None, creation_level: None })
        .collect();
    area.add_spawns(&crate::egress::frame::Game::default(), &spawns, 1);
    for record in &records {
        area.restore_monster(record, &|_| true);
        let unit = area.st.units.iter().rposition(|u| u.kind == UNIT_MONSTER && u.guid == record.guid).unwrap() as UnitId;
        let cmd = area.st.ai.commands(unit).into_iter().find(|c| c[0] == 10);
        let want = [10, record.ai_argument as i32, record.ai_argument2 as i32, 0, 0];
        if cmd != Some(want) {
            fails.push(format!("guid {}: command 10 {cmd:?} want {want:?}", record.guid));
        }
        if area.st.ai.map_ai_of(unit) != record.map_ai.as_ref() {
            fails.push(format!("guid {}: map AI {:?}", record.guid, area.st.ai.map_ai_of(unit)));
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("
"));
}

/// Check class-specific command, AI argument and appearance restoration. An inactive hireling
/// keeps its allocated unit for relocation. Ordinary pets leave the owner's list.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn inactive_records_keep_class_state_and_pet_flags() {
    use crate::monster::live::inactive::{SaveRules, type_flag};
    use super::summon::{PetList, uflag};
    let positions: Vec<(i32, i32)> = (0..8).map(|k| (110 + 2 * k, 100)).collect();
    let (mut area, z) = class_area(2, &nec_levels(&[]), 20, &positions);
    let base = area.st.rules.class.base_id;
    let save = SaveRules { save_monsters: true, restore: 1 };
    let mut fails = Vec::new();
    // z0: class 0x10b with command 10 (0, 4); z1: 0x137; z2: 0x138; z3: the summoner flag.
    area.st.units[z[0] as usize].class_id = 0x10b;
    *area.st.ai.cmd_if_not_exists(z[0], 10) = [10, 0, 4, 9, 0];
    area.st.units[z[1] as usize].class_id = 0x137;
    area.st.units[z[1] as usize].components[10] = 0x55;
    area.st.units[z[2] as usize].class_id = 0x138;
    area.st.units[z[2] as usize].components[10] = 0x21;
    area.st.units[z[3] as usize].summoner = true;
    let mut records = Vec::new();
    for &unit in &z[..4] {
        records.push(area.save_or_free_monster(unit, &save, &mut || 0).expect("saved"));
    }
    // z4 / z5: BaseId 0x44 and 0x21f with AI arguments (1, 2, 3).
    for (&unit, b) in z[4..6].iter().zip([0x44, 0x21f]) {
        area.st.rules.class.base_id = b;
        let ai = &mut area.st.units[unit as usize].ai.as_mut().unwrap().ai;
        (ai.arg0, ai.arg1, ai.arg2) = (1, 2, 3);
        records.push(area.save_or_free_monster(unit, &save, &mut || 0).expect("saved"));
    }
    area.st.rules.class.base_id = base;
    let words: Vec<_> = records.iter().map(|r| (r.ai_argument, r.ai_argument2, r.type_flags & type_flag::MONSTER_FLAG2)).collect();
    let want = [(0, 4, 0), (0x55, 0, 0), (0x21, 0, 0), (0, 0, 0x40), (3, 0, 0), (1, 0, 0)];
    if words != want {
        fails.push(format!("records {words:?} want {want:?}"));
    }
    let spawns: Vec<SpawnSpec> = records
        .iter()
        .map(|r| SpawnSpec { guid: r.guid, x: r.pos.0, y: r.pos.1, seed: (0x2468, 666), room: 1, class: None, creation_level: None })
        .collect();
    area.add_spawns(&crate::egress::frame::Game::default(), &spawns, 1);
    let mut restored = Vec::new();
    for (k, record) in records.iter().enumerate() {
        if k >= 4 {
            area.st.rules.class.base_id = [0x44, 0x21f][k - 4];
        }
        area.restore_monster(record, &|_| true);
        let unit = area.st.units.iter().rposition(|u| u.kind == UNIT_MONSTER && u.guid == record.guid).unwrap() as UnitId;
        restored.push(unit);
    }
    area.st.rules.class.base_id = base;
    let cmd10 = area.st.ai.commands(restored[0]).into_iter().find(|c| c[0] == 10);
    if cmd10 != Some([10, 0, 4, 0, 0]) {
        fails.push(format!("0x10b command 10 {cmd10:?}"));
    }
    let comps = |unit: UnitId| (area.st.units[unit as usize].components[10], area.st.units[unit as usize].components[11]);
    let (c1, c2) = (comps(restored[1]), comps(restored[2]));
    if c1.0 != 0x55 || c2 != (0x21, 0x21) {
        fails.push(format!("components 0x137 {c1:?} 0x138 {c2:?}"));
    }
    let args = |unit: UnitId| area.st.units[unit as usize].ai.as_ref().map(|a| (a.ai.arg0, a.ai.arg2));
    if args(restored[4]).map(|a| a.1) != Some(3) || args(restored[5]).map(|a| a.0) != Some(1) {
        fails.push(format!("AI arguments {:?} {:?}", args(restored[4]), args(restored[5])));
    }
    // Compare mercenary flags, a player's hireling and a non-hireling pet.
    let caster_guid = area.st.units[CASTER as usize].guid;
    area.st.combat.merc.mercs.insert(z[6]);
    if area.save_or_free_monster(z[6], &save, &mut || 0).is_some() {
        fails.push("a mercenary was saved".to_string());
    }
    let pet = z[7];
    let pet_guid = area.st.units[pet as usize].guid;
    area.st.combat.summon.set_flag(pet, uflag::ISREVIVE, true);
    {
        let ai = &mut area.st.units[pet as usize].ai.as_mut().unwrap().ai;
        ai.owner_ex_type = crate::monster::ai::UNIT_PLAYER;
        ai.owner_ex_guid = caster_guid;
    }
    let mut lists = vec![PetList::default(); 8];
    lists[7].pets.push(pet_guid);
    area.st.combat.summon.pets.insert(CASTER, lists);
    let forced = SaveRules { save_monsters: true, restore: 2 };
    let record = area.save_or_free_monster(pet, &forced, &mut || 0);
    match &record {
        Some(record) if record.deleted => {}
        other => fails.push(format!("hireling record {other:?}")),
    }
    let unit = &area.st.units[pet as usize];
    if unit.kind != UNIT_MONSTER || unit.room.is_some() {
        fails.push(format!("hireling kind {} room {:?}", unit.kind, unit.room));
    }
    if let Some(mut record) = record {
        record.pos = (record.pos.0 + 3, record.pos.1 + 1);
        // Relocation links the unit into the newly allocated room on the collision map.
        area.st.units[pet as usize].room = Some(0);
        area.restore_monster(&record, &|_| true);
        if area.st.units[pet as usize].pos != record.pos {
            fails.push(format!("relocated to {:?} want {:?}", area.st.units[pet as usize].pos, record.pos));
        }
        // Moving into an occupied room reschedules the neutral monster's decision two frames
        // later.
        let think = area.timers.pending_frame(TimerFamily::Monster, &pet, EVENT_AI_THINK);
        let mode = area.st.units[pet as usize].mode;
        if mode != mode::NEUTRAL || think != area.st.frame as i32 + 2 {
            fails.push(format!("occupied relocation: mode {mode} think at {think}, frame {}", area.st.frame));
        }
        // In an empty room, clear update data without rescheduling.
        let record = area.save_or_free_monster(pet, &forced, &mut || 0);
        if let Some(mut record) = record {
            record.pos = (record.pos.0 - 2, record.pos.1);
            area.st.units[pet as usize].do_update = true;
            area.st.units[pet as usize].room = Some(0);
            area.restore_monster(&record, &|_| false);
            let unit = &area.st.units[pet as usize];
            if unit.pos != record.pos || unit.do_update || !unit.queue.is_empty() {
                fails.push(format!("unoccupied relocation at {:?} update {}", unit.pos, unit.do_update));
            }
        } else {
            fails.push("second hireling save".to_string());
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// Check unique type bits and ownership. Detaching a minion preserves its siblings. Releasing a
/// self-owned leader clears every minion's owner.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn monster_type_umods_and_minion_lists() {
    let (mut area, z) = class_area(2, &nec_levels(&[]), 20, &[(110, 100), (111, 100), (112, 100)]);
    let mut fails = Vec::new();
    let types = |area: &mut Area, unit: UnitId| [2u16, 4, 8, 16, 10].map(|m| area.with_ctx(|ctx| ctx.check_monster_type(unit, m)));
    if types(&mut area, z[0]) != [false; 5] {
        fails.push("a fresh zombie has a monster type".to_string());
    }
    area.with_ctx(|ctx| ctx.init_umods(z[0], 0xF, true));
    area.with_ctx(|ctx| ctx.init_umods(z[1], 0xF, false));
    area.with_ctx(|ctx| ctx.set_monster_data_flags(z[2], montype::MINION, true));
    for (unit, want) in [(z[0], [false, false, true, false, true]), (z[1], [false; 5]), (z[2], [false, false, false, true, false])] {
        let got = types(&mut area, unit);
        if got != want {
            fails.push(format!("unit {unit}: types {got:?} want {want:?}"));
        }
    }
    let owner_guid = |area: &Area, unit: UnitId| area.st.units[unit as usize].ai.as_ref().map(|a| a.ai.owner_ex_guid);
    area.with_ctx(|ctx| {
        ctx.assign_minion_owner(z[0], Some(z[0]), false, false);
        for &m in &z[1..] {
            ctx.assign_minion_owner(m, Some(z[0]), false, false);
            ctx.add_minion_to_list(z[0], Some(m));
        }
    });
    let g = |k: usize| ZOMBIE_GUID + k as u32;
    if area.st.combat.summon.minions.get(&z[0]) != Some(&vec![g(2), g(1)]) {
        fails.push(format!("list {:?}", area.st.combat.summon.minions));
    }
    area.with_ctx(|ctx| ctx.free_monster_minions(z[1]));
    if area.st.combat.summon.minions.get(&z[0]) != Some(&vec![g(2)]) || owner_guid(&area, z[1]) != Some(crate::monster::ai::NO_OWNER) || owner_guid(&area, z[2]) != Some(g(0)) {
        fails.push(format!("minion free: {:?} owners {:?} {:?}", area.st.combat.summon.minions, owner_guid(&area, z[1]), owner_guid(&area, z[2])));
    }
    area.with_ctx(|ctx| ctx.free_monster_minions(z[0]));
    if area.st.combat.summon.minions.get(&z[0]).is_some_and(|l| !l.is_empty()) || owner_guid(&area, z[2]) != Some(crate::monster::ai::NO_OWNER) {
        fails.push(format!("owner free: {:?} owner {:?}", area.st.combat.summon.minions, owner_guid(&area, z[2])));
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

#[test]
fn party_poll_samples_life_before_same_frame_regeneration() {
    use crate::egress::frame::{PlayerTimer, set_event};
    use d2_gs::d2gs_messages::ServerMessage;

    let mut game = Game { clients: vec![archer_client(3, 0).client, observer_client(3).client], ..Default::default() };
    for client in &mut game.clients {
        client.room = Some(1);
    }
    let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &[archer_spec(), observer_spec()], &[]);
    area.st.combat.party_order = Some(vec![(3, vec![OBSERVER_GUID, ARCHER_GUID])]);
    game.frame = summon::ALLY_INFO_FIRST - 1;
    game.clients[1].unit.as_mut().unwrap().hpregen = -1;
    set_event(&mut game, 1, PlayerTimer::Regen, summon::ALLY_INFO_FIRST);
    area.game_loop(&mut game).unwrap();
    assert_eq!(game.clients[1].unit.unwrap().hitpoints, (4 << 8) - 1);
    let reports: Vec<_> = crate::live_quest_tests::queued_frames(&game.clients[0]).iter().filter_map(|packet| {
        match ServerMessage::decode(packet) {
            Ok(ServerMessage::AllyPartyInfo(info)) => Some((info.unit_id, info.life_percent)),
            _ => None,
        }
    }).collect();
    assert_eq!(reports, [(OBSERVER_GUID as i32, 100)]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn party_timer_reads_effective_life_and_tracks_distant_allies_per_recipient() {
    use crate::monster::live::ai_view::LiveRoom;
    use d2_gs::d2gs_messages::{ServerMessage, s2c};

    let mut game = Game { clients: vec![archer_client(3, 0).client, observer_client(3).client], ..Default::default() };
    game.clients[0].room = Some(1);
    game.clients[1].room = Some(2);
    let mut area = Area::new(monster_rules(0, [1; 3]), &game, &[archer_spec()], &[]);
    let room = |id, level| LiveRoom {
        rect: [80, 80, 80, 40], near: vec![id], seed: Seed::from_words(id, 0), town: false, los_draw: false, level, populated: true,
    };
    area.set_rooms([(1, room(1, 2)), (2, room(2, 3))]);
    area.st.frame = 1;
    let ally = area.add_player(&game, &observer_spec(), &[]);
    area.st.combat.party_order = Some(vec![(3, vec![OBSERVER_GUID, ARCHER_GUID])]);
    area.sync_players_in(&game);
    let observer = &mut area.st.units[ally as usize];
    observer.item_stats.insert(stat::MAXHP << 16, 4 << 8);
    observer.pos = (152, 100);

    let poll = |area: &mut Area, through: u32| {
        while area.st.frame < through {
            area.st.frame += 1;
            area.dispatch_timer_families(area.st.frame as i32, &[TimerFamily::Player]);
        }
        std::mem::take(&mut area.st.combat.direct)
    };
    let life = |unit_id: u32, life_percent, area| ServerMessage::AllyPartyInfo(s2c::AllyPartyInfo {
        is_player: 1, unit_id: unit_id as i32, life_percent, area,
    }).encode();
    let position = |unit_id, x| ServerMessage::PartyAutomap(s2c::PartyAutomap { unit_id, x, y: 100 }).encode();

    // At distance 50 only the life and room level reach each player on its own tick.
    assert!(poll(&mut area, 249).is_empty());
    assert_eq!(poll(&mut area, 250), [(0, life(OBSERVER_GUID, 50, 3))]);
    assert_eq!(poll(&mut area, 251), [(1, life(ARCHER_GUID, 100, 2))]);
    area.st.units[ally as usize].pos = (153, 100);
    area.st.units[ally as usize].room = Some(1);
    assert_eq!(poll(&mut area, 280), [(0, life(OBSERVER_GUID, 50, 2)), (0, position(OBSERVER_GUID, 153))]);
    assert_eq!(poll(&mut area, 281), [(1, position(ARCHER_GUID, 100))]);
    assert_eq!(poll(&mut area, 310), [(0, position(OBSERVER_GUID, 153))]);

    let next_poll = |area: &Area, unit| area.timers.pending_frame(TimerFamily::Player, &unit, summon::EVENT_ALLY_INFO);
    assert_eq!(next_poll(&area, ally), 311);
    area.remove_player(1);
    assert_eq!(next_poll(&area, ally), 0);
    assert_eq!(next_poll(&area, 0), 340);
    assert!(!area.st.combat.party_life.contains_key(&ally));
    assert!(poll(&mut area, 340).is_empty());

    // A different character occupies the vacant seat. Its first unpartied poll
    // still rearms, and the next one has no history for the archer.
    let mut newcomer = observer_client(NO_PARTY).client;
    newcomer.guid = 3;
    newcomer.char_name = b"Newcomer".to_vec();
    newcomer.room = Some(1);
    newcomer.unit.as_mut().unwrap().position = (153, 100);
    game.clients[1] = newcomer;
    let replacement = area.add_player(&game, &observer_spec(), &[]);
    area.st.combat.party_order = Some(Vec::new());
    game.clients[0].party_id = NO_PARTY;
    area.sync_players_in(&game);
    assert_ne!(replacement, ally);
    assert!(poll(&mut area, 590).is_empty());
    assert_eq!(next_poll(&area, replacement), 620);
    game.clients[0].party_id = 4;
    game.clients[1].party_id = 4;
    area.st.combat.party_order = Some(vec![(4, vec![3, ARCHER_GUID])]);
    area.sync_players_in(&game);
    assert_eq!(poll(&mut area, 610), [(0, life(3, 100, 2)), (0, position(3, 153))]);
    assert_eq!(poll(&mut area, 620), [(1, life(ARCHER_GUID, 100, 2)), (1, position(ARCHER_GUID, 100))]);
}

#[test]
fn pet_regeneration_reaches_only_viewers_hostile_to_the_final_owner() {
    use crate::egress::frame::relation::HOSTILE;

    let mut game = Game { clients: vec![placed_archer(), observer_client(3).client], ..Default::default() };
    game.clients[0].party_id = 3;
    game.clients[1].room = Some(1);
    let spawns = [(ZOMBIE_GUID, 106), (ZOMBIE_GUID + 1, 110)].map(|(guid, x)| SpawnSpec {
        guid, x, y: 100, seed: (1, 2), room: 1, class: None, creation_level: None,
    });
    let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &[archer_spec(), observer_spec()], &spawns);
    area.sync_players_in(&game);
    area.clear_update_data();
    area.with_ctx(|ctx| {
        ctx.assign_minion_owner(2, Some(CASTER), false, false);
        ctx.assign_minion_owner(3, Some(2), false, false);
        for id in [2, 3] {
            let unit = ctx.um(id);
            unit.set(stat::MAXHP, 16 << 8);
            unit.set(stat::HITPOINTS, 8 << 8);
            unit.set(stat::LAST_SENT_HP_PCT, 64);
            unit.set(stat::HPREGEN, 1 << 8);
            ctx.regen_and_poison_decreaser(id);
            assert_eq!(ctx.u(id).stat(stat::LAST_SENT_HP_PCT), 72);
        }
    });
    for pet in &area.st.units[2..] {
        assert!(area.st.drain_queue(&game, 0, pet).is_empty());
        assert!(area.st.drain_queue(&game, 1, pet).is_empty());
    }

    game.clients[1].player_list[0].relationship_flags = HOSTILE;
    area.sync_players_in(&game);
    for pet in &area.st.units[2..] {
        assert!(area.st.drain_queue(&game, 0, pet).is_empty());
        let packets = area.st.drain_queue(&game, 1, pet);
        assert_eq!(packets.len(), 1);
        assert_eq!((packets[0][0], packets[0][6]), (0xAB, 72));
    }
}

#[test]
fn pet_life_reports_the_pets_current_room_level() {
    use crate::monster::live::ai_view::LiveRoom;
    use d2_gs::d2gs_messages::{ServerMessage, s2c};

    let mut area = crate::monster::live_tests::kill_award_area();
    let pet = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER).unwrap().id;
    let guid = area.st.units[pet as usize].guid;
    area.st.combat.level_id = 2;
    area.set_rooms([(3, LiveRoom {
        rect: [80, 80, 80, 40], near: vec![3], seed: Seed::from_words(3, 0), town: true, los_draw: false, level: 75, populated: true,
    })]);
    area.with_ctx(|ctx| ctx.assign_minion_owner(pet, Some(CASTER), false, false));
    for (room, hp, level) in [(Some(3), 100, 75), (None, 50, 0)] {
        let unit = &mut area.st.units[pet as usize];
        unit.room = room;
        unit.set(stat::MAXHP, 100 << 8);
        unit.set(stat::HITPOINTS, hp << 8);
        area.with_ctx(|ctx| ctx.send_pet_ally_info(CASTER, pet));
        let expected = ServerMessage::AllyPartyInfo(s2c::AllyPartyInfo {
            is_player: 0, unit_id: guid as i32, life_percent: hp as u16, area: level,
        });
        assert_eq!(std::mem::take(&mut area.st.combat.direct), [(0, expected.encode())]);
    }
}

/// Send initial life once. Changes above eight percentage points send immediately. Smaller
/// changes wait until the seventh skipped update.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn pet_life_update_gating() {
    let (mut area, _) = class_area(2, &nec_levels(&[]), 20, &[(130, 100)]);
    nec_on(&mut area, 75, None, (97, 100));
    let golem = *spawned(&area, shared().rules.skills[75].summon).first().expect("clay golem");
    let sent = |area: &Area| area.st.combat.summon.log.iter().filter_map(|e| if let SummonEvent::Ally { life, .. } = e { Some(*life) } else { None }).collect::<Vec<u16>>();
    let mut fails = Vec::new();
    if sent(&area) != vec![100] {
        fails.push(format!("on create {:?}", sent(&area)));
    }
    let ally = |area: &mut Area| area.with_ctx(|ctx| ctx.send_pet_ally_info(CASTER, golem));
    ally(&mut area);
    let max = area.st.units[golem as usize].stat(stat::MAXHP);
    area.st.units[golem as usize].set(stat::HITPOINTS, ((max >> 8) * 95 / 100) << 8);
    let pct = area.with_ctx(|ctx| ctx.life_percentage(golem));
    for _ in 0..6 {
        ally(&mut area);
    }
    let after_six = sent(&area);
    ally(&mut area);
    let after_seven = sent(&area);
    area.st.units[golem as usize].set(stat::HITPOINTS, ((max >> 8) / 2) << 8);
    let half_pct = area.with_ctx(|ctx| ctx.life_percentage(golem));
    ally(&mut area);
    let half = sent(&area);
    if !(92..100).contains(&pct) || after_six != vec![100] || after_seven != vec![100, pct as u16] || half != vec![100, pct as u16, half_pct as u16] {
        fails.push(format!("pct {pct}: six {after_six:?} seven {after_seven:?} half {half:?}"));
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn raised_skeletons_use_mastery_appearance_and_keep_the_mage_element() {
    use super::summon::STATE_SKEL_MASTERY;

    // Both classes share head, torso, legs and arms. Only the warrior takes a weapon.
    for (mastery, body, weapon) in [
        (None, [0, 0, 0, 0, 0], 0),
        (Some(1), [0, 0, 0, 0, 0], 0),
        (Some(3), [0, 0, 0, 0, 1], 1),
        (Some(8), [2, 1, 1, 1, 2], 4),
        (Some(15), [2, 1, 1, 2, 2], 4),
    ] {
        for (skill, class) in [(70, 363), (80, 364)] {
            let (mut area, z) = class_area(2, &[(skill, 1)], 4, &[(104, 100)]);
            kill(&mut area, z[0]);
            if let Some(level) = mastery {
                let player = &mut area.st.units[CASTER as usize];
                let mut list = StatList::new(0, 0, player.kind, player.guid);
                list.state = STATE_SKEL_MASTERY;
                list.set_stat(skill_sor::STAT_MODIFIER_LEVEL, level, 0);
                player.states.attach(list);
                player.states.set(&area.st.rules.states, STATE_SKEL_MASTERY, true);
            }
            assert!(nec_on(&mut area, skill, Some(z[0]), (0, 0)));
            let pet = spawned(&area, class)[0];
            let c = area.st.units[pet as usize].components;
            assert_eq!(c[..5], body, "class {class}, mastery {mastery:?}");
            if class == 363 {
                assert_eq!(c[5], weapon);
            } else {
                assert_eq!(c[11], c[12]);
                assert!(c[11] < 4);
            }
        }
    }
}

#[test]
fn summon_life_bonuses_refresh_regeneration_before_the_refill() {
    for (flat, percent, life, regen) in [(false, false, 20, 3), (true, false, 28, 7), (true, true, 35, 8)] {
        let mut area = hell_leech_area();
        area.st.rules.class.damage_regen = 4;
        let mut row = SkillRow {
            passivestat: [-1; 14], aurastat: [-1; 6], auraevent: [-1; 3], calc: [-1; 10], ..Default::default()
        };
        if flat {
            row.passivestat[0] = stat::MAXHP as i32;
        }
        if percent {
            row.calc[0] = 4;
        }
        let rules = area.st.combat.rules.as_mut().unwrap();
        rules.skills = vec![SkillRow::default(), row].into();
        // Eight fixed-point life points, then a 25 percent bonus.
        rules.skill_code = vec![8, 0, 8, 0, 7, 25, 0].into();
        rules.summon.stat_events.resize(8, [0; 4]);
        area.with_ctx(|ctx| {
            let pet = ctx.um(2);
            pet.set(stat::MAXHP, 20 << 8);
            pet.set(stat::HITPOINTS, 10 << 8);
            pet.set(stat::HPREGEN, 3);
            assert!(ctx.apply_summon_buffs(CASTER, 2, 1, 1, 0));
            let pet = ctx.u(2);
            assert_eq!(pet.stat(stat::MAXHP), life << 8);
            assert_eq!(pet.stat(stat::HITPOINTS), life << 8);
            assert_eq!(pet.stat(stat::HPREGEN), regen);
            ctx.um(2).set(stat::HITPOINTS, 10 << 8);
            ctx.regen_and_poison_decreaser(2);
            assert_eq!(ctx.u(2).stat(stat::HITPOINTS), (10 << 8) + regen);
        });
    }
}

/// Compare skeleton bonuses at mastery levels one and eight. Summon Resist adds fire, lightning,
/// cold and poison resistance without cold absorption.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn masteries_and_summon_resist() {
    let rules = &shared().rules;
    let row = rules.skills[70];
    let mut fails = Vec::new();
    let mut runs = Vec::new();
    for mastery in [1, 8] {
        let (mut area, z) = class_area(2, &nec_levels(&[(69, mastery)]), 4, &[(104, 100)]);
        area.st.units[CASTER as usize].set(super::summon::STAT_PASSIVE_SUMMON_RESIST, 40);
        kill(&mut area, z[0]);
        if !nec_on(&mut area, 70, Some(z[0]), (0, 0)) {
            fails.push(format!("mastery {mastery}: raise refused {:?}", unported_area(&area)));
            continue;
        }
        let Some(&skel) = spawned(&area, row.summon).first() else {
            fails.push(format!("mastery {mastery}: no skeleton"));
            continue;
        };
        let calcs: Vec<(u32, i32)> = (0..5)
            .filter(|&k| row.passivestat[k] >= 0)
            .map(|k| (row.passivestat[k] as u32, area.with_ctx(|ctx| ctx.skill_calc_value(CASTER, row.passivecalc[k], 70, 1))))
            .collect();
        let stats: Vec<i32> = calcs.iter().map(|&(id, _)| area.st.units[skel as usize].stat(id)).collect();
        let pct = area.with_ctx(|ctx| ctx.skill_calc_value(CASTER, row.calc[0], 70, 1));
        let u = &area.st.units[skel as usize];
        let regen = area.st.class_rules(skel).class.damage_regen;
        assert_eq!(u.stat(stat::HPREGEN), (u.stat(stat::MAXHP) >> 8) * regen >> 4, "mastery {mastery}");
        // Fire, lightning, cold and poison resistance stat IDs.
        let resists = [39u32, 41, 43, 45].map(|s| u.stat(s));
        if resists.iter().any(|&r| r < 40) {
            fails.push(format!("mastery {mastery}: resists {resists:?}"));
        }
        runs.push((calcs, stats, pct, u.stat(stat::MAXHP)));
    }
    if let [(c1, s1, p1, h1), (c8, s8, p8, h8)] = &runs[..] {
        for k in 0..c1.len() {
            if s8[k] - s1[k] != c8[k].1 - c1[k].1 {
                fails.push(format!("stat {}: {} -> {} want delta {}", c1[k].0, s1[k], s8[k], c8[k].1 - c1[k].1));
            }
        }
        // Apply the percentage life bonus after passive stats.
        if (p1 == p8 && !c1.iter().any(|c| c.0 == stat::MAXHP)) && h1 != h8 {
            fails.push(format!("life {h1} ({p1}%) -> {h8} ({p8}%)"));
        }
        if c1 == c8 && p1 == p8 {
            fails.push("skeleton mastery changes no calc of skill 70".into());
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// Bone Spirit follows a moving zombie through guided missile steering.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn bone_spirit_homes_on_its_target() {
    let rules = &shared().rules;
    let id = rules.skills[93].srvmissile[1] as usize;
    let param = rules.missiles[id].param[0];
    let mut fails = Vec::new();
    for targeted in [true, false] {
        let (mut area, z) = class_area(2, &nec_levels(&[]), 2000, &[(120, 100)]);
        area.st.units[CASTER as usize].target = targeted.then_some(z[0]);
        area.st.combat.sorc.cursor.insert(CASTER, (120, 100));
        area.with_ctx(|ctx| ctx.spawn_missile_function_at(CASTER, 93, 1));
        let Some(guid) = area.st.combat.events.iter().find_map(|e| if let MissileEvent::Launch { guid, missile, .. } = e { (*missile == id).then_some(*guid) } else { None }) else {
            fails.push(format!("targeted {targeted}: no launch {:?}", unported_area(&area)));
            continue;
        };
        let tx = area.st.combat.flights[&guid].target_xy;
        if tx.0 != if targeted { 1 } else { 2 } || tx.1 != 20 {
            fails.push(format!("targeted {targeted}: TargetX/Y {tx:?}"));
        }
        // Moving the zombie moves its collision footprint.
        area.with_ctx(|ctx| ctx.relocate_monster(z[0], 118, 110));
        let start = area.st.combat.flights[&guid].direction;
        let mut turned = None;
        let mut track = Vec::new();
        for step in 0..80 {
            let Some(f) = area.st.combat.flights.get(&guid) else { break };
            let (remaining, direction) = (f.remaining, f.direction);
            track.push((remaining, (f.fixed.0 >> 16, f.fixed.1 >> 16), direction));
            area.with_ctx(|ctx| ctx.missile_step(guid));
            if turned.is_none() && area.st.combat.flights.get(&guid).is_some_and(|f| f.direction != direction) {
                turned = Some((step, remaining));
            }
        }
        let hit = area.st.combat.events.iter().any(|e| matches!(e, MissileEvent::Retire { guid: g, why: Retire::Hit { target, .. }, .. } if *g == guid && *target == z[0]));
        match (targeted, turned) {
            (true, Some((_, remaining))) => {
                let p = if param <= 0 { 5 } else { param };
                if remaining % p != 0 || !hit {
                    let retire: Vec<_> = area.st.combat.events.iter().filter(|e| matches!(e, MissileEvent::Retire { guid: g, .. } if *g == guid)).collect();
                    fails.push(format!("homing turned at current frame {remaining} (period {p}), hit {hit}; {retire:?} track {track:?}"));
                }
            }
            (true, None) => fails.push(format!("homing never turned from {start:?}")),
            (false, Some((step, remaining))) => {
                // A point-targeted missile retargets the nearby zombie only on its final frame.
                use crate::monster::live::combat::skill_ama::AmaEvent;
                let retarget = area.st.combat.ama_log.iter().any(|e| matches!(e, AmaEvent::Retarget { guid: g, target: Some(t), target_x: 5, recalc: true, .. } if *g == guid && *t == z[0]));
                if rules.missiles[id].srv_hit_func != 10 || !retarget || remaining > 1 {
                    fails.push(format!("untargeted missile turned at step {step} (current frame {remaining}), retarget {retarget}"));
                }
            }
            (false, None) => {
                if hit {
                    fails.push("untargeted missile hit the moved zombie".into());
                }
            }
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// Find the first item class with the metal flag required for Iron Golem.
fn metal_item_code(data: &crate::item::ground::LootData) -> [u8; 4] {
    let tables = &data.tables;
    (0..)
        .map_while(|c| tables.item(c))
        .find(|row| row.bitfield1() & 2 != 0 && tables.item_type_row(row.item_type()).is_some_and(|t| t.body().1 != 0))
        .map(|row| row.code_bytes())
        .expect("a metal item")
}

fn loot_data() -> std::sync::Arc<crate::item::ground::LootData> {
    static DATA: std::sync::OnceLock<std::sync::Arc<crate::item::ground::LootData>> = std::sync::OnceLock::new();
    DATA.get_or_init(|| {
        let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
        let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
        std::sync::Arc::new(crate::item::ground::LootData::load(&mut archives).unwrap())
    })
    .clone()
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn ancients_roll_equipment_before_the_unique_level_bonus() {
    use crate::monster::live::MonsterTraits;
    use crate::preset_resources::act1_town::moor_border::room_population::PopulationHook;
    use crate::umod_init::UmodInit;

    for class in 540..=542 {
        let rules = super::mon_skill_tests::installed_rules(class);
        let spawn = SpawnSpec { guid: 1, x: 100, y: 100, seed: (17, 666), room: 0, class: None, creation_level: None };
        let mut area = Area::new(rules, &Default::default(), &[], &[spawn]);
        area.st.loot = Some(crate::item::ground::Loot::new(loot_data(), 0));
        let unit = area.with_ctx(|ctx| ctx.find_monster(1).unwrap());
        let level = area.st.units[unit as usize].stat(umod::ustat::LEVEL);
        area.apply_monster_traits(&[MonsterTraits {
            guid: 1,
            monster_type: montype::UNIQUE,
            hooks: vec![PopulationHook::EquipFromClassTable],
            umod_inits: vec![UmodInit { umod: 4, apply: true, ..Default::default() }],
            ..Default::default()
        }]);
        assert_eq!(area.st.units[unit as usize].stat(umod::ustat::LEVEL), level + 3);
        let items = &area.st.combat.summon.items[&unit];
        assert_eq!(items.len(), 4);
        assert!(items.iter().all(|item| item.item_level == level));
        assert!(area.st.combat.summon.equipment[&unit].iter().all(|item| item.item_level == level));
    }
}

/// Iron Golem rejects a healing potion and consumes an eligible metal item from the ground.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn iron_golem_takes_a_ground_metal_item() {
    let rules = &shared().rules;
    let data = loot_data();
    let code = metal_item_code(&data);
    let (mut area, _) = class_area(2, &nec_levels(&[]), 20, &[(130, 100)]);
    let mut loot = crate::item::ground::Loot::new(data.clone(), 0);
    let potion = loot.place(&mut crate::path::CollisionMap::default(), *b"hp1 ", (99, 104), 1, true, None).unwrap();
    let metal = loot.place(&mut crate::path::CollisionMap::default(), code, (98, 104), 1, true, None).unwrap();
    area.st.loot = Some(loot);
    let mut fails = Vec::new();
    nec_on(&mut area, 75, None, (97, 100));
    let clay = spawned(&area, rules.skills[75].summon);
    area.st.combat.summon.item_target.insert(CASTER, potion);
    if nec_on(&mut area, 90, None, (99, 104)) {
        fails.push("st 20 accepted a potion".into());
    }
    area.st.combat.summon.item_target.insert(CASTER, metal);
    if !nec_on(&mut area, 90, None, (98, 104)) {
        fails.push(format!("st 20 refused {} {:?}", String::from_utf8_lossy(&code), unported_area(&area)));
    }
    let golems = spawned(&area, rules.skills[90].summon);
    let at = area.st.combat.summon.log.iter().rev().find_map(|e| if let SummonEvent::Spawn { at, .. } = e { Some(*at) } else { None });
    let item_left = area.st.loot.as_ref().is_some_and(|l| l.find(metal).is_none() && l.deleted.iter().any(|d| d.2 == metal));
    let equip = area.st.combat.summon.log.iter().find_map(|e| if let SummonEvent::Equip { unit, item, .. } = e { golems.contains(unit).then_some(*item) } else { None });
    let class = data.tables.class_from_code(u32::from_le_bytes(code)).unwrap();
    let body = data.tables.item(class).map(|r| data.tables.item_type_row(r.item_type()).unwrap().body().1);
    let pets: Vec<(u8, u32)> = area.st.combat.summon.log.iter().filter_map(|e| if let SummonEvent::Pet { action, guid, .. } = e { Some((*action, *guid)) } else { None }).collect();
    let allies = area.st.combat.summon.log.iter().filter(|e| matches!(e, SummonEvent::Ally { .. })).count();
    if golems.len() != 1 || at.is_none_or(|a| (a.0 - 98).abs().max((a.1 - 104).abs()) > 3) || !item_left {
        fails.push(format!("golems {golems:?} at {at:?} item left {item_left}"));
    }
    if equip.map(|e| (e.loc, e.code)) != body.map(|b| (b, u32::from_le_bytes(code))) {
        fails.push(format!("equip {equip:?} want bodyloc {body:?}"));
    }
    let clay_guid = clay.first().map(|&c| area.st.units[c as usize].guid);
    if clay_guid.is_none_or(|g| !pets.contains(&(0, g))) || allies != 2 {
        fails.push(format!("pets {pets:?} allies {allies}"));
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// Bone Wall starts at the cursor and grows in both directions through two maker missiles.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn bone_wall_makers_build_the_wall() {
    let rules = &shared().rules;
    let row = rules.skills[78];
    let (mut area, _) = class_area(2, &nec_levels(&[]), 20, &[(130, 100)]);
    nec_on(&mut area, 78, None, (100, 108));
    let length = area.with_ctx(|ctx| ctx.skill_calc_value(CASTER, row.calc[1], 78, 1)) / 2;
    let makers: Vec<u32> = area.st.combat.flights.keys().copied().collect();
    for _ in 0..200 {
        for &g in &makers {
            area.with_ctx(|ctx| ctx.missile_step(g));
        }
    }
    let pieces = spawned(&area, row.summon);
    let mut fails = Vec::new();
    let Some(&wall) = pieces.first() else { panic!("no wall {:?}", unported_area(&area)) };
    let positions: Vec<(i32, i32)> = pieces.iter().map(|&p| area.st.units[p as usize].pos).collect();
    let minions = area.st.combat.summon.minions.get(&wall).cloned().unwrap_or_default();
    let left = makers.iter().filter(|g| area.st.combat.flights.contains_key(g)).count();
    if pieces.len() as i32 != 1 + 2 * length || minions.len() as i32 != 2 * length || left != 0 {
        fails.push(format!("length {length}: pieces {positions:?} minions {minions:?} makers left {left}"));
    }
    let distinct: BTreeSet<(i32, i32)> = positions.iter().copied().collect();
    if distinct.len() != positions.len() || positions.iter().any(|p| p.1 != positions[0].1) {
        fails.push(format!("pieces not in one row: {positions:?}"));
    }
    if pieces.iter().any(|p| !area.st.combat.summon.umods.get(p).is_some_and(|u| u.contains(&0xF))) {
        fails.push("umod 15 missing".into());
    }
    assert!(fails.is_empty(), "{}\n{:?}", fails.join("\n"), unported_area(&area));
}

// ---- TCP: a Druid, an Assassin and a Necromancer, each with an observer and an idle client ----

pub(super) const IDLE_GUID: u32 = 3;

#[derive(Clone, Copy, Debug)]
pub(super) enum Step {
    /// 0x05 at a point.
    At(u16, i32, i32),
    /// 0x06 on a monster.
    Unit(u16, u32),
    /// 0x06 on a ground item (unit type 4).
    Item(u16, u32),
    /// 0x16 on a ground item (inventory), no skill.
    Pick(u32),
    /// Leave 25 frames between casts that share the skill delay.
    Wait,
}

impl Step {
    fn skill(self) -> u16 {
        match self {
            Step::At(s, ..) | Step::Unit(s, _) | Step::Item(s, _) => s,
            Step::Pick(_) | Step::Wait => 0,
        }
    }
}

pub(super) struct Run {
    pub(super) caster: Vec<Vec<u8>>,
    pub(super) observer: Vec<Vec<u8>>,
    pub(super) idle: Vec<Vec<u8>>,
    pub(super) report: EncounterReport,
}

/// One session: the caster (`class`, unit 0 at (100, 100), life and mana 1000, the skills of
/// the steps at level 1) selects each step's skill (0x3C) and casts it a frame later, steps 25
/// frames apart from frame 90; the observer and an idle client (guid 3 at (96, 96)) only read;
/// fixture zombies of [`fixture_rules`] at `zombies` with life `hp`; `ground` items for the
/// Iron Golem; area level 2.
pub(super) fn session(class: u8, name: &[u8], steps: &[Step], zombies: &[(u32, i32, i32)], hp: i16, ground: Vec<([u8; 4], i32, i32, u32, Option<i32>)>, arms: fn(&mut Area)) -> Run {
    session_with(class, name, steps, zombies, hp, ground, arms, Vec::new())
}

/// [`session`] with further monsters `(guid, x, y, class rules)` of their own classes.
#[allow(clippy::too_many_arguments)]
pub(super) fn session_with(class: u8, name: &[u8], steps: &[Step], zombies: &[(u32, i32, i32)], hp: i16, ground: Vec<([u8; 4], i32, i32, u32, Option<i32>)>, arms: fn(&mut Area), others: Vec<(u32, i32, i32, Rules)>) -> Run {
    let mut config = encounter(0xFFFF, 0xFFFF, 0, hp, None);
    config.rules = fixture_rules(hp);
    config.frames = 100 + 25 * steps.len() as u32 + 200;
    config.spawns = zombies.iter().map(|&(guid, x, y)| SpawnSpec { guid, x, y, seed: (guid ^ 0x1357_9BDF, 666), room: 1, class: None, creation_level: None }).collect();
    config.spawns.extend(others.iter().map(|(guid, x, y, r)| SpawnSpec { guid: *guid, x: *x, y: *y, seed: (guid ^ 0x1357_9BDF, 666), room: 1, class: Some(r.class.id), creation_level: None }));
    if !ground.is_empty() {
        config.loot = Some(crate::monster::encounter::LootConfig { data: loot_data(), forced_seed: 0, ground, carried: Vec::new() });
    }
    let client = &mut config.clients[0].client;
    client.class = class;
    client.char_name = name.to_vec();
    let unit = client.unit.as_mut().unwrap();
    (unit.hitpoints, unit.max_life, unit.mana, unit.max_mana) = (1000 << 8, 1000 << 8, 1000 << 8, 1000 << 8);
    let mut idle = observer_client(0xFFFF);
    idle.client.client_no = 3;
    idle.client.guid = IDLE_GUID;
    idle.client.char_name = b"Idle".to_vec();
    idle.client.unit.as_mut().unwrap().position = (96, 96);
    config.clients.push(idle);
    config.players.push(PlayerSpec { client: 2, seed: (0x0DDB_A11, 666), ..observer_spec() });
    let mut script = logon(class, name);
    config.commands.clear();
    for (k, step) in steps.iter().enumerate() {
        let frame = 90 + 25 * k as u32;
        if let Step::Wait = *step {
            continue;
        }
        if let Step::Pick(guid) = *step {
            config.commands.push((frame, Command::Interact { client: 0 }));
            script.push(0x16);
            script.extend(4u32.to_le_bytes());
            script.extend(guid.to_le_bytes());
            script.extend(0u32.to_le_bytes());
            continue;
        }
        config.commands.push((frame, Command::SelectSkill { client: 0 }));
        script.push(0x3C);
        script.extend(step.skill().to_le_bytes());
        script.extend(0x8000u16.to_le_bytes());
        script.extend(u32::MAX.to_le_bytes());
        match *step {
            Step::Unit(_, guid) | Step::Item(_, guid) => {
                config.commands.push((frame + 1, Command::LeftSkillOnUnit { client: 0 }));
                script.push(0x06);
                script.extend(if matches!(step, Step::Item(..)) { 4u32 } else { 1u32 }.to_le_bytes());
                script.extend(guid.to_le_bytes());
            }
            Step::Pick(_) | Step::Wait => unreachable!(),
            Step::At(_, x, y) => {
                config.commands.push((frame + 1, Command::LeftSkillOnLocation { client: 0 }));
                script.push(0x05);
                script.extend((x as u16).to_le_bytes());
                script.extend((y as u16).to_le_bytes());
            }
        }
    }
    let levels: BTreeMap<i32, i32> = steps.iter().filter(|s| !matches!(s, Step::Pick(_) | Step::Wait)).map(|s| (i32::from(s.skill()), 1)).collect();
    let class_id = i32::from(class);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let mut classes = summon_classes().rules.clone();
        classes.extend(others.into_iter().map(|o| o.3));
        crate::monster::encounter::serve_level_encounter(&listener, &config, classes, Default::default(), move |area: &mut Area| {
            install_monstats(area);
            let i = shared();
            area.st.combat.rules = Some(i.rules.clone());
            crate::monster::live::combat::mon_skill::init_spawned_skills(&mut area.st);
            area.st.units[0].class = class_id;
            area.st.combat.arms.insert(0, ctables::arms(&i.anim, class_id, None, None));
            arms(area);
            area.st.combat.game_seed = crate::seed::streams::GameStream::new(Seed::from_words(0, 7));
            area.st.combat.skill_levels.insert(0, levels);
            area.st.combat.level_id = 2;
        })
    });
    let read = |script: Vec<u8>| {
        let mut wire = TcpStream::connect(address).unwrap();
        wire.set_read_timeout(Some(Duration::from_secs(240))).unwrap();
        wire.write_all(&script).unwrap();
        thread::spawn(move || {
            let mut received = Vec::new();
            wire.read_to_end(&mut received).unwrap();
            received
        })
    };
    let caster = read(script);
    let observer = read(logon(4, b"Observer"));
    let idle = read(logon(1, b"Idle"));
    let report = server.join().unwrap().unwrap();
    Run { caster: packets(&caster.join().unwrap()), observer: packets(&observer.join().unwrap()), idle: packets(&idle.join().unwrap()), report }
}

pub(super) fn no_arms(_: &mut Area) {}

/// The installed MonStats table and the class rules of every skill's `summon` class
/// (`ClassTables::rules`), so the summons run their own MonStats rows and AI.
pub(super) struct SummonClasses {
    pub(super) monstats: Vec<u8>,
    pub(super) monstats2: Vec<u8>,
    pub(super) rules: Vec<Rules>,
}

pub(super) fn summon_classes() -> &'static SummonClasses {
    use crate::live_handoff::{ClassTables, LiveGame};
    static CLASSES: std::sync::OnceLock<SummonClasses> = std::sync::OnceLock::new();
    CLASSES.get_or_init(|| {
        let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
        let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
        let tables = ClassTables::read(&mut archives).unwrap();
        let mut read = |member: &str| archives.read(member).unwrap().unwrap_or_else(|| panic!("{member}")).bytes;
        let (monstats, monstats2) = (read(crate::monster::monstats::MONSTATS_MEMBER), read(crate::monster::monstats::MONSTATS2_MEMBER));
        let game = LiveGame { difficulty: 0, expansion: true, multiplayer: true };
        let ids: BTreeSet<i32> = shared().rules.skills.iter().map(|r| r.summon).filter(|&c| c >= 0).collect();
        let rules = ids.into_iter().filter_map(|class| tables.rules(class, game).ok()).collect();
        SummonClasses { monstats, monstats2, rules }
    })
}

/// `set_monstats` with the installed table (the AI rows and the spawn sizes of every class).
pub(super) fn install_monstats(area: &mut Area) {
    use crate::monster::tables::{AnimData, MonClassTable};
    let c = summon_classes();
    let table = crate::monster::monstats::MonStatsTable::parse(&c.monstats, &c.monstats2).unwrap();
    let anim = AnimData::parse(&shared_anim_bytes()).unwrap();
    let classes = MonClassTable::parse(&c.monstats, &c.monstats2, &anim).unwrap();
    let rows = (0..table.len() as i32)
        .filter_map(|id| classes.class(id).map(|k| (id, crate::monster::live::ai_view::SpawnRow { size_x: k.size_x, spawn_col: k.spawn_col.unwrap_or(0) })))
        .collect();
    area.set_monstats(table, rows);
}

fn shared_anim_bytes() -> Vec<u8> {
    let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    archives.read(crate::monster::tables::ANIMDATA_MEMBER).unwrap().unwrap().bytes
}

/// Failure context: the hits by attacker, the moves per summon, the AI think functions run.
pub(super) fn diag(run: &Run) -> String {
    let mut hits: BTreeMap<UnitId, usize> = BTreeMap::new();
    let mut thinks: BTreeMap<(UnitId, &str), usize> = BTreeMap::new();
    for e in &run.report.events {
        match e {
            Event::Hit { attacker, .. } => *hits.entry(*attacker).or_default() += 1,
            Event::Think { unit, function, .. } => *thinks.entry((*unit, *function)).or_default() += 1,
            _ => {}
        }
    }
    let kills: Vec<(u32, UnitId, UnitId)> = run.report.events.iter().filter_map(|e| if let Event::Kill { frame, victim, killer } = e { Some((*frame, *victim, *killer)) } else { None }).collect();
    let mut moves: BTreeMap<u32, usize> = BTreeMap::new();
    for t in &run.report.summon_tracks {
        *moves.entry(t.1).or_default() += 1;
    }
    let launches: BTreeMap<UnitId, usize> = run.report.missiles.iter().fold(BTreeMap::new(), |mut m, e| {
        if let MissileEvent::Launch { owner, .. } = e {
            *m.entry(*owner).or_default() += 1;
        }
        m
    });
    let spawned: Vec<(UnitId, i32, u32)> = spawns(run).iter().map(|s| (s.4, s.1, s.2)).collect();
    format!("kills {kills:?} spawns {spawned:?} hits {hits:?} moves {moves:?} launches {launches:?} thinks {thinks:?} unported {:?}", unported(&run.report).into_iter().collect::<BTreeSet<_>>())
}

/// Two katars (HT2) for the Assassin, their damage on the unit.
pub(super) fn katars(area: &mut Area) {
    let i = shared();
    let (weapon, other) = (item(i, b"ktr", WEAPON_GUID, &[]), item(i, b"ktr", QUIVER_GUID, &[]));
    for arm in [&weapon, &other] {
        for (id, value) in weapon_damage_stats(&arm.profile) {
            area.st.units[0].set(id, value);
        }
    }
    area.st.combat.arms.insert(0, ctables::arms(&i.anim, 6, Some(weapon), Some(other)));
}

/// The observer's 0x4C / 0x4D casts of the caster (guid 1) with the skill.
pub(super) fn casts(stream: &[Vec<u8>], skill_id: u16) -> usize {
    stream.iter().filter(|p| matches!(p[0], 0x4C | 0x4D) && p[2..6] == ARCHER_GUID.to_le_bytes() && p[6..8] == skill_id.to_le_bytes()).count()
}

fn state_on_wire(stream: &[Vec<u8>], unit_type: u8, guid: u32, state: u8) -> bool {
    stream.iter().any(|p| p.len() >= 7 && p[1] == unit_type && p[2..6] == guid.to_le_bytes() && ((p[0] == 0xA7 && p[6] == state) || (p[0] == 0xA8 && p.len() > 7 && p[7] == state)))
}

/// Spawn frame, class, GUID, cell and unit for each summon.
pub(super) fn spawns(run: &Run) -> Vec<(u32, i32, u32, (i32, i32), UnitId)> {
    run.report.summon_log.iter().filter_map(|e| if let SummonEvent::Spawn { frame, class, guid, at, unit, .. } = e { Some((*frame, *class, *guid, *at, *unit)) } else { None }).collect()
}

fn pets(run: &Run) -> Vec<(u32, u8, u32)> {
    run.report.summon_log.iter().filter_map(|e| if let SummonEvent::Pet { frame, action, guid, .. } = e { Some((*frame, *action, *guid)) } else { None }).collect()
}

pub(super) fn units_of(run: &Run, class: i32) -> BTreeSet<UnitId> {
    spawns(run).into_iter().filter(|s| s.1 == class).map(|s| s.4).collect()
}

pub(super) fn hits_by(run: &Run, units: &BTreeSet<UnitId>) -> usize {
    run.report.events.iter().filter(|e| matches!(e, Event::Hit { attacker, .. } if units.contains(attacker))).count()
}

/// The monster positions a stream carries for `guid` (0xAC, 0x68, 0x6B, 0x6C and 0x6D give
/// the current position; 0x67 the destination and is skipped).
pub(super) fn wire_positions(stream: &[Vec<u8>], guid: u32) -> Vec<(i32, i32)> {
    stream
        .iter()
        .filter_map(|p| match wire::decode(p).ok().flatten()?.0 {
            MonsterPacket::Assign(a) if a.id.0 == guid => Some(a.position),
            MonsterPacket::MoveToTarget { id, position, .. }
            | MonsterPacket::ActionAt { id, position, .. }
            | MonsterPacket::TargetActionAt { id, position, .. }
            | MonsterPacket::Stop { id, position, .. }
                if id.0 == guid =>
            {
                Some(position)
            }
            _ => None,
        })
        .map(|p| (i32::from(p.x), i32::from(p.y)))
        .collect()
}

/// Every cast reaches the observer; every summon reaches the observer and the idle client
/// (0xAC); no teleport: each summon's server track (`summon_tracks`, one entry per frame it
/// moved) starts at its spawn cell and never moves more than 2 cells per axis per frame; no
/// drift: each current position the observer and the idle client receive is one the server
/// held.
pub(super) fn session_check(run: &Run, steps: &[Step], who: &str, fails: &mut Vec<String>) {
    let mut want: BTreeMap<u16, usize> = BTreeMap::new();
    for s in steps.iter().filter(|s| !matches!(s, Step::Wait)) {
        *want.entry(s.skill()).or_default() += 1;
    }
    for (&skill, &n) in &want {
        let got = casts(&run.observer, skill);
        if got != n {
            fails.push(format!("{who}: skill {skill}: {got} casts on the observer, want {n}"));
        }
    }
    for (frame, class, guid, at, _) in spawns(run) {
        let track: Vec<(u32, (i32, i32))> = run.report.summon_tracks.iter().filter(|t| t.1 == guid).map(|t| (t.0, t.2)).collect();
        let mut prev = (frame, at);
        for &(f, pos) in &track {
            let span = f.saturating_sub(prev.0).max(1) as i32;
            if (pos.0 - prev.1.0).abs() > 2 * span || (pos.1 - prev.1.1).abs() > 2 * span {
                fails.push(format!("{who}: summon {class} {guid:#x} jumps {:?} -> {pos:?} at frame {f}: {track:?}", prev.1));
                break;
            }
            prev = (f, pos);
        }
        let held: BTreeSet<(i32, i32)> = track.iter().map(|t| t.1).chain([at]).collect();
        for (stream, name) in [(&run.observer, "observer"), (&run.idle, "idle")] {
            let seen = wire_positions(stream, guid);
            if seen.is_empty() {
                fails.push(format!("{who}: summon {class} {guid:#x} never reached the {name}"));
            }
            if let Some(p) = seen.iter().find(|p| !held.contains(p)) {
                fails.push(format!("{who}: summon {class} {guid:#x} at {p:?} on the {name}, never on the server: {track:?}"));
            }
        }
    }
}

/// Run Druid, Assassin and Necromancer summon sessions over TCP with observer and idle clients.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn summons_of_three_classes_over_tcp() {
    use Step::{At, Item, Unit, Wait};
    let rules = &shared().rules;
    let mut fails: Vec<String> = Vec::new();

    // ---- Druid ----
    let zombies = [(0x20, 108, 100), (0x21, 110, 104), (0x22, 112, 96)];
    let steps = [
        At(221, 104, 100),
        At(221, 104, 100),
        At(227, 104, 100),
        At(237, 104, 100),
        At(247, 104, 100),
        At(226, 102, 102),
        At(236, 102, 102),
        At(246, 102, 102),
        At(222, 104, 104),
        At(231, 104, 104),
        At(241, 104, 104),
    ];
    let run = session(5, b"Druid", &steps, &zombies, 400, Vec::new(), no_arms);
    session_check(&run, &steps, "druid", &mut fails);
    let sp = spawns(&run);
    for s in steps {
        let class = rules.skills[s.skill() as usize].summon;
        let want = steps.iter().filter(|t| t.skill() == s.skill()).count();
        let got = sp.iter().filter(|x| x.1 == class).count();
        if got != want {
            fails.push(format!("druid: skill {} class {class}: {got} spawns, want {want}", s.skill()));
        }
    }
    let spirits: Vec<(u32, u32)> = [226usize, 236, 246].iter().filter_map(|&s| sp.iter().find(|x| x.1 == rules.skills[s].summon).map(|x| (x.0, x.2))).collect();
    let pet_log = pets(&run);
    if rules.skills[226].pettype == rules.skills[236].pettype && spirits.len() == 3 {
        for k in 0..2 {
            let (frame, _) = spirits[k + 1];
            let old = spirits[k].1;
            if !pet_log.iter().any(|&(f, a, g)| f == frame && a == 0 && g == old) {
                fails.push(format!("druid: spirit {old:#x} not removed at frame {frame}: {pet_log:?}"));
            }
        }
    }
    let sob = rules.skills[246];
    if let Some(&aura) = sob.sumskill.iter().find(|&&k| k > 0 && rules.skills[k as usize].aura()) {
        let state = rules.skills[aura as usize].aurastate;
        if let Some(&(_, guid)) = spirits.last()
            && state > 0
            && !state_on_wire(&run.observer, 1, guid, state as u8)
        {
            fails.push(format!("druid: Spirit of Barbs aura state {state} not on the observer"));
        }
    }
    let fighters: BTreeSet<UnitId> = [221usize, 227, 237, 247].iter().flat_map(|&s| units_of(&run, rules.skills[s].summon)).collect();
    if hits_by(&run, &fighters) == 0 {
        fails.push(format!("druid: no summon hit a zombie; {}", diag(&run)));
    }

    // ---- Assassin ----
    let zombies = [(0x20, 108, 100), (0x21, 110, 104), (0x22, 112, 96)];
    // Space Blade Sentinel and both shadow skills around their shared delays of 50 and 150 frames
    // respectively.
    let steps = [
        At(257, 110, 100),
        At(261, 104, 98),
        At(262, 104, 102),
        At(268, 102, 98),
        At(271, 103, 99),
        At(272, 103, 101),
        At(276, 102, 100),
        Wait,
        Wait,
        Wait,
        Wait,
        At(279, 102, 102),
        At(264, 100, 100),
    ];
    let run = session(6, b"Assassin", &steps, &zombies, 400, Vec::new(), katars);
    session_check(&run, &steps, "assassin", &mut fails);
    let sp = spawns(&run);
    for s in steps.iter().filter(|s| !matches!(s, Wait | At(264, ..))) {
        let class = rules.skills[s.skill() as usize].summon;
        if !sp.iter().any(|x| x.1 == class) {
            fails.push(format!("assassin: skill {} class {class} not spawned", s.skill()));
        }
    }
    for shadow in [268usize, 279] {
        let units = units_of(&run, rules.skills[shadow].summon);
        let items = run.report.summon_log.iter().filter(|e| matches!(e, SummonEvent::Equip { unit, .. } if units.contains(unit))).count();
        if items == 0 {
            fails.push(format!("assassin: shadow {shadow} got no items"));
        }
    }
    // Check that both sentry AI types run. These assertions cover decisions independently of
    // sequence-mode launches.
    for (skill, think) in [(261usize, "ThinkAssassinSentry"), (271, "ThinkAssassinSentry"), (276, "ThinkDeathSentry")] {
        let units = units_of(&run, rules.skills[skill].summon);
        let ran = run.report.events.iter().any(|e| matches!(e, Event::Think { unit, function, .. } if units.contains(unit) && *function == think));
        if units.is_empty() || !ran {
            fails.push(format!("assassin: skill {skill} sentry did not run {think}; {}", diag(&run)));
        }
    }
    let cloak = rules.skills[264].auratargetstate;
    if cloak > 0 && !zombies.iter().any(|z| state_on_wire(&run.observer, 1, z.0, cloak as u8)) {
        fails.push(format!("assassin: cloak state {cloak} on no zombie"));
    }

    // ---- Necromancer ----
    let data = loot_data();
    let code = metal_item_code(&data);
    let ground = vec![(code, 98, 104, 1, None)];
    let mut probe = crate::item::ground::Loot::new(data.clone(), 0);
    let metal = probe.place(&mut crate::path::CollisionMap::default(), code, (98, 104), 1, true, None).unwrap();
    const A: u32 = 0x20;
    const B: u32 = 0x21;
    const C: u32 = 0x22;
    const P: u32 = 0x23;
    const FAR: u32 = 0x24;
    let zombies = [(A, 104, 100), (B, 104, 102), (C, 106, 100), (P, 100, 92), (FAR, 118, 92), (0x25, 116, 108), (0x26, 120, 104), (0x27, 112, 114), (0x28, 94, 98), (0x29, 95, 104)];
    // Bone Prison first (every zombie dies at its first hit); Bone Spear along y 100 kills A
    // and C, Teeth kills B; the corpses are raised two steps later. 0x28 and 0x29 stand west of
    // the caster, out of the missiles' way, for the pets.
    let steps = [Unit(88, P), At(84, 107, 100), At(67, 104, 102), At(75, 97, 100), Unit(70, A), Unit(80, B), Unit(95, C), Item(90, metal), At(78, 100, 110), Unit(93, FAR)];
    let run = session(2, b"Necro", &steps, &zombies, 1, ground, no_arms);
    session_check(&run, &steps, "necro", &mut fails);
    let sp = spawns(&run);
    for skill in [75usize, 70, 80, 90] {
        let class = rules.skills[skill].summon;
        let got = sp.iter().filter(|x| x.1 == class).count();
        if got != 1 {
            fails.push(format!("necro: skill {skill} class {class}: {got} spawns"));
        }
    }
    if !run.report.nec.iter().any(|e| matches!(e, super::skill_nec::NecEvent::Revive { .. })) {
        fails.push("necro: no revive".into());
    }
    let bone = rules.skills[78].summon;
    let mut lists: BTreeMap<UnitId, usize> = BTreeMap::new();
    for e in &run.report.summon_log {
        if let SummonEvent::Minion { owner, added: true, .. } = e {
            *lists.entry(*owner).or_default() += 1;
        }
    }
    let bones = sp.iter().filter(|x| x.1 == bone).count() as i32;
    let (mut calc_area, _) = class_area(2, &nec_levels(&[]), 1, &[]);
    let length = calc_area.with_ctx(|ctx| ctx.skill_calc_value(0, rules.skills[78].calc[1], 78, 1)) / 2;
    let sizes: Vec<usize> = lists.values().copied().collect();
    if bones != 13 + 2 * length || !sizes.contains(&11) || !sizes.contains(&(2 * length as usize)) {
        fails.push(format!("necro: bone pieces {bones} want {} (length {length}), minion lists {lists:?}", 13 + 2 * length));
    }
    let clay = sp.iter().find(|x| x.1 == rules.skills[75].summon).map(|x| x.2);
    let iron = sp.iter().find(|x| x.1 == rules.skills[90].summon).map(|x| (x.0, x.2));
    let pet_log = pets(&run);
    match (clay, iron) {
        (Some(c), Some((frame, _))) => {
            if !pet_log.iter().any(|&(f, a, g)| f == frame && a == 0 && g == c) {
                fails.push(format!("necro: clay golem not replaced at {frame}: {pet_log:?}"));
            }
        }
        _ => fails.push(format!("necro: golems {clay:?} {iron:?}")),
    }
    if run.report.ground_items.iter().any(|g| g.0 == metal) {
        fails.push("necro: the golem's item stayed on the ground".into());
    }
    let ally: Vec<(u32, u16)> = run
        .caster
        .iter()
        .filter_map(|p| match d2_gs::d2gs_messages::ServerMessage::decode(p) {
            Ok(d2_gs::d2gs_messages::ServerMessage::AllyPartyInfo(a)) => Some((a.unit_id as u32, a.life_percent)),
            _ => None,
        })
        .collect();
    let skeleton = sp.iter().find(|x| x.1 == rules.skills[70].summon).map(|x| x.2);
    for (name, guid) in [("clay golem", clay), ("iron golem", iron.map(|i| i.1)), ("skeleton", skeleton)] {
        if guid.is_none_or(|g| !ally.iter().any(|a| a.0 == g)) {
            fails.push(format!("necro: no 0x7F for the {name}: {ally:?}"));
        }
    }
    if run.observer.iter().any(|p| p[0] == 0x7F) {
        fails.push("necro: a 0x7F reached the observer".into());
    }
    let spirit = rules.skills[93].srvmissile[1] as usize;
    let spirit_guids: BTreeSet<u32> = run.report.missiles.iter().filter_map(|e| if let MissileEvent::Launch { guid, missile, .. } = e { (*missile == spirit).then_some(*guid) } else { None }).collect();
    let spirit_hit = run.report.missiles.iter().any(|e| matches!(e, MissileEvent::Retire { why: Retire::Hit { .. }, guid, .. } if spirit_guids.contains(guid)));
    if !spirit_hit {
        fails.push(format!("necro: Bone Spirit hit nothing ({} launched)", spirit_guids.len()));
    }
    let fighters: BTreeSet<UnitId> = [70usize, 80, 90].iter().flat_map(|&s| units_of(&run, rules.skills[s].summon)).collect();
    if hits_by(&run, &fighters) == 0 {
        fails.push(format!("necro: no skeleton, mage or golem hit a zombie; {}", diag(&run)));
    }
    let unported: BTreeMap<&str, usize> = unported(&run.report).into_iter().fold(BTreeMap::new(), |mut m, w| {
        *m.entry(w).or_default() += 1;
        m
    });
    assert!(fails.is_empty(), "{}\nnecro unported {unported:#?}", fails.join("\n"));
}

// Poison, monster equipment and Telekinesis.

/// Poison requires positive rate and duration. Equal or stronger poison replaces the rate and
/// timeout. Regeneration ticks stop at zero life and credit the poison owner with the kill.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn poison_lists_follow_damage_apply_poison() {
    use super::poison::{PoisonEvent, STATE_POISON};
    let (mut area, z) = class_area(2, &nec_levels(&[]), 20, &[(104, 100)]);
    let z = z[0];
    let mut fails = Vec::new();
    let caster_guid = area.st.units[CASTER as usize].guid;
    area.with_ctx(|ctx| {
        ctx.apply_poison(Some(CASTER), 0, 10, z);
        ctx.apply_poison(Some(CASTER), 5, 0, z);
    });
    if area.st.units[z as usize].states.by_state(STATE_POISON).is_some() || !area.st.combat.summon.poison_log.is_empty() {
        fails.push("a zero rate or length applied poison".to_string());
    }
    let list = |area: &Area| {
        let u = &area.st.units[z as usize];
        u.states.by_state(STATE_POISON).map(|i| {
            let l = &u.states.lists[i];
            (l.base(stat::HPREGEN), l.timeout, l.flags & 2, l.owner_type, l.owner_guid)
        })
    };
    let frame_of = |area: &Area| match area.st.combat.summon.poison_log.last() {
        Some(PoisonEvent::Apply { frame, .. }) => *frame as i32,
        _ => -1,
    };
    area.with_ctx(|ctx| ctx.apply_poison(Some(CASTER), 64, 50, z));
    let now = frame_of(&area);
    if list(&area) != Some((-64, now + 50, 2, 0, caster_guid)) || !area.st.units[z as usize].states.get(STATE_POISON) {
        fails.push(format!("new list {:?} at {now}", list(&area)));
    }
    area.with_ctx(|ctx| ctx.apply_poison(Some(CASTER), 32, 100, z));
    if list(&area) != Some((-64, now + 50, 2, 0, caster_guid)) || !matches!(area.st.combat.summon.poison_log.last(), Some(PoisonEvent::Weaker { rate: 32, .. })) {
        fails.push(format!("weaker {:?}", list(&area)));
    }
    area.with_ctx(|ctx| ctx.apply_poison(Some(CASTER), 64, 80, z));
    if list(&area) != Some((-64, now + 80, 2, 0, caster_guid)) {
        fails.push(format!("equal {:?}", list(&area)));
    }
    area.with_ctx(|ctx| ctx.apply_poison(Some(CASTER), 128, 30, z));
    if list(&area) != Some((-128, now + 30, 2, 0, caster_guid)) {
        fails.push(format!("stronger {:?}", list(&area)));
    }
    let lists = area.st.units[z as usize].states.lists.iter().filter(|l| l.state == STATE_POISON).count();
    if lists != 1 {
        fails.push(format!("{lists} poison lists"));
    }

    // The regen tick: the zombie's own regen is cleared so the net regen is the poison's.
    let u = &mut area.st.units[z as usize];
    u.set(stat::HPREGEN, 0);
    u.set(stat::MAXHP, 1000);
    u.set(stat::HITPOINTS, 300);
    let mut life = Vec::new();
    for _ in 0..3 {
        area.with_ctx(|ctx| ctx.regen_and_poison_decreaser(z));
        life.push(area.st.units[z as usize].stat(stat::HITPOINTS));
    }
    if life != [172, 44, 0] {
        fails.push(format!("life {life:?} want [172, 44, 0]"));
    }
    if !area.st.combat.summon.poison_log.iter().any(|e| matches!(e, PoisonEvent::Kill { victim, killer: Some(CASTER), .. } if *victim == z)) {
        fails.push(format!("no poison kill by the caster: {:?}", area.st.combat.summon.poison_log));
    }
    assert!(fails.is_empty(), "{}\n{:?}", fails.join("\n"), unported_area(&area));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn monster_equipment_rescales_living_hitpoints_and_regeneration() {
    let data = loot_data();
    let mut loot = crate::item::ground::Loot::new(data.clone(), 0);
    let (mut area, ids) = class_area(0, &[], 100, &[(105, 100), (110, 100), (115, 100)]);
    area.st.rules.class.damage_regen = 4;
    for (id, (life, expected)) in ids.into_iter().zip([(100, 125), (40, 50), (0, 0)]) {
        let guid = loot.place(&mut crate::path::CollisionMap::default(), *b"lea ", (100, 100), 1, true, None).unwrap();
        let mut armor = loot.items[loot.find(guid).unwrap()].item.clone();
        armor.mode = crate::item::generate::mode::CURSOR;
        armor.set(stat::MAXHP, 25 << 8);
        area.with_ctx(|ctx| {
            let u = ctx.um(id);
            u.set(stat::MAXHP, 100 << 8);
            u.set(stat::HITPOINTS, life << 8);
            u.set(stat::HPREGEN, 25);
            assert!(ctx.equip_item_to_body_loc(id, armor, 3, &data));
            let u = ctx.u(id);
            assert_eq!(u.stat(stat::MAXHP), 125 << 8);
            assert_eq!(u.stat(stat::HITPOINTS), expected << 8);
            assert_eq!(u.stat(stat::HPREGEN), if life > 0 { 31 } else { 25 });
        });
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn monster_equipment_registers_each_hit_event_once_and_removes_it_on_unequip() {
    const ITEM_KNOCKBACK: u32 = 81;
    let data = loot_data();
    let mut loot = crate::item::ground::Loot::new(data.clone(), 0);
    let (mut area, ids) = class_area(0, &[], 100, &[(105, 100)]);
    let unit = ids[0];
    let guid = loot.place(&mut crate::path::CollisionMap::default(), *b"lea ", (100, 100), 1, true, None).unwrap();
    let mut armor = loot.items[loot.find(guid).unwrap()].item.clone();
    armor.mode = crate::item::generate::mode::CURSOR;
    armor.set(ITEM_KNOCKBACK, 1);
    area.with_ctx(|ctx| {
        assert!(ctx.equip_item_to_body_loc(unit, armor, 3, &data));
        ctx.refresh_monster_item_stats(unit, &data);
        for kind in [5, 6] {
            let mut damage = Damage::default();
            ctx.um(unit).seed = Seed::from_words(0, 1);
            ctx.dispatch_sorc_events(kind, unit, skill_sor::Other::Unit(CASTER), Some(&mut damage));
            assert_ne!(damage.result_flags & 8, 0);
            assert_eq!(ctx.u(unit).seed.words(), (1, 0));
        }
        ctx.st.combat.summon.equipment.remove(&unit);
        ctx.refresh_monster_item_stats(unit, &data);
        let mut events = ctx.st.combat.sorc.unit_events.get(&unit).into_iter().flatten();
        assert!(!events.any(|e| e.queue == 2 && e.owner == (ITEM_KNOCKBACK << 16) as i32));
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn shadow_level_bonus_updates_regeneration_before_equipment() {
    // Both shadows start with 376 life and gain 15% per extra rank. Only whole
    // points of the increased maximum contribute to their different rates.
    for (skill, level, rate) in [(268, 1, 70), (268, 4, 102), (279, 4, 68)] {
        let (mut area, _) = class_area(6, &[(skill, level)], 10, &[]);
        area.st.combat.sorc.cursor.insert(CASTER, (104, 100));
        area.with_ctx(|ctx| ctx.ass_do(CASTER, skill, level));
        let pet = spawned(&area, shared().rules.skills[skill as usize].summon)[0];
        let max = (376 << 8) * (100 + 15 * (level - 1)) / 100;
        area.with_ctx(|ctx| {
            assert_eq!(ctx.u(pet).stat(stat::MAXHP), max);
            assert_eq!(ctx.u(pet).stat(stat::HITPOINTS), max);
            assert_eq!(ctx.u(pet).stat(stat::HPREGEN), rate);
            ctx.um(pet).set(stat::HITPOINTS, max - 256);
            ctx.regen_and_poison_decreaser(pet);
            assert_eq!(ctx.u(pet).stat(stat::HITPOINTS), max - 256 + rate);
        });
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn shadow_master_blades_of_ice_needs_two_usable_weapons_for_the_second_strike() {
    use crate::item::generate::{PAGE_NONE, flag, mode};
    use crate::item::item_save_replenish_tests::make_item;
    use crate::monster::states::{delta_packets, send_width};
    use d2_gs::unit_states::{StateMessage, decode_state_message};

    let data = loot_data();
    let master = shared().rules.skills[279];
    let ice = shared().rules.skills[274];
    for disabled in [false, true] {
        let (mut area, ids) = class_area(6, &[], 1000, &[(104, 100), (106, 100)]);
        let (shadow, target) = (ids[0], ids[1]);
        area.st.units[shadow as usize].class_id = master.summon;
        area.st.classes.push(summon_classes().rules.iter().find(|r| r.class.id == master.summon).unwrap().clone());
        area.st.loot = Some(crate::item::ground::Loot::new(data.clone(), 0));
        let right = make_item(&data.tables, 100, b"ktr ", mode::EQUIPMENT, PAGE_NONE, 4);
        let mut left = make_item(&data.tables, 101, b"ktr ", mode::EQUIPMENT, PAGE_NONE, 5);
        if disabled {
            left.flags |= flag::DISABLED;
        }
        area.st.combat.summon.equipment.insert(shadow, vec![right, left]);
        mon_skill::add_skill(&mut area.st, shadow, 274, 5);
        area.st.combat.current_skill.insert(shadow, 274);
        area.with_ctx(|ctx| {
            ctx.assign_minion_owner(shadow, Some(CASTER), false, false);
            ctx.set_state(shadow, master.aurastate as u32, true);
            let tracked = ctx.u(target).path_target_ref();
            let unit = ctx.um(shadow);
            unit.target = Some(target);
            unit.path.dynamic.as_mut().unwrap().set_target(tracked);
            unit.mode = mon_skill::MODE_SEQUENCE;
            unit.anim.speed = 0x100 * 140 / 100;
            ctx.mon_init_sequence(shadow);

            // At 140% speed the two action markers land on whole frames 6 and 11.
            for (ticks, frame, count) in [(5, 6, 1), (2, 11, 2)] {
                for _ in 0..ticks {
                    ctx.mon_update_skill_cast_animation(shadow);
                }
                let anim = &ctx.u(shadow).anim;
                assert_eq!(anim.seq.as_ref().unwrap().frame >> 8, frame);
                assert!(matches!(anim.action_frame, 1 | 2));
                ctx.um(shadow).states.clear_changes();
                ctx.um(shadow).seed = Seed::from_words(0, 1);
                ctx.mon_update_skill_cast_animation(shadow);
                assert_eq!(ctx.st.combat.do_done.contains(&shadow), disabled || count == 2);
                let unit = ctx.u(shadow);
                let rules = &ctx.st.rules.states;
                let packets = delta_packets(UNIT_MONSTER as u8, unit.guid, &unit.states, rules);
                if disabled && count == 2 {
                    assert!(packets.is_empty());
                    continue;
                }
                assert_eq!(packets.len(), 1);
                let (message, _) = decode_state_message(&packets[0], |id| send_width(rules, id)).unwrap();
                assert!(matches!(message, StateMessage::Set { unit_type: 1, unit_id, state, stats }
                    if unit_id == unit.guid && i32::from(state) == ice.aurastate
                        && stats.iter().any(|s| i32::from(s.stat) == ice.aurastat[0] && s.value == count)));
            }
        });
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn shadow_attack_activates_only_the_selected_claw_damage() {
    use crate::item::generate::{flag, mode};
    use crate::monster::damage::{DamageHost, calculate_offensive_damage};

    let data = loot_data();
    for (class, primary, other) in [(417, 4, 5), (418, 4, 5), (417, 5, 4), (418, 5, 4)] {
        let (mut area, ids) = class_area(6, &[], 100, &[(105, 100)]);
        let unit = ids[0];
        area.st.units[unit as usize].class_id = class;
        area.st.classes.push(summon_classes().rules.iter().find(|r| r.class.id == class).unwrap().clone());
        let mut loot = crate::item::ground::Loot::new(data.clone(), 0);
        for (slot, min, fire) in [(primary, 7, 3), (other, 11, 5)] {
            let guid = loot.place(&mut crate::path::CollisionMap::default(), *b"ktr ", (100, 100), 1, true, None).unwrap();
            let mut claw = loot.items[loot.find(guid).unwrap()].item.clone();
            claw.mode = mode::CURSOR;
            claw.set(cstat::MINDAMAGE, min);
            claw.set(cstat::MAXDAMAGE, min + 1);
            claw.set(cstat::FIREMINDAM, fire);
            claw.set(cstat::FIREMAXDAM, fire);
            claw.set(stat::STRENGTH, 2);
            area.with_ctx(|ctx| assert!(ctx.equip_item_to_body_loc(unit, claw, slot, &data)));
        }
        area.st.loot = Some(loot);
        area.with_ctx(|ctx| {
            let bonus = |ctx: &Ctx<'_>, stat: u32| ctx.u(unit).item_stats.get(&(stat << 16)).copied().unwrap_or(0);
            assert_eq!(bonus(ctx, stat::STRENGTH), 4);
            assert_eq!(bonus(ctx, cstat::MINDAMAGE), 0);
            assert_eq!(bonus(ctx, cstat::FIREMINDAM), 0);

            let first = ctx.st.combat.summon.equipment[&unit][0].guid;
            let second = ctx.st.combat.summon.equipment[&unit][1].guid;
            assert_eq!(DamageHost::active_weapon(ctx, unit), Some(if primary == 4 { first } else { second }));
            ctx.st.combat.current_skill.insert(unit, 254);
            assert_eq!(DamageHost::active_weapon(ctx, unit), Some(first));
            for reset in [0, 0, 1] {
                let mut damage = Damage::default();
                calculate_offensive_damage(ctx, unit, CASTER, &mut damage, reset, 128);
                assert_eq!(damage.fire, 3 << 8);
                assert_eq!(bonus(ctx, cstat::MINDAMAGE), 7);
                assert_eq!(bonus(ctx, stat::STRENGTH), 4);
            }

            // At 140% speed Dragon Claw crosses its action markers on whole frames 6 and 11.
            ctx.st.combat.current_skill.insert(unit, 260);
            ctx.um(unit).anim.speed = 0x100 * 140 / 100;
            ctx.mon_init_sequence(unit);
            for (ticks, guid, min, fire) in [(5, first, 7, 3), (3, second, 11, 5)] {
                for _ in 0..ticks {
                    ctx.mon_advance(unit);
                }
                assert_eq!(ctx.u(unit).anim.action_frame, 1);
                assert_eq!(DamageHost::active_weapon(ctx, unit), Some(guid));
                let mut damage = Damage::default();
                calculate_offensive_damage(ctx, unit, CASTER, &mut damage, 0, 128);
                assert_eq!(damage.fire, fire << 8);
                assert_eq!(bonus(ctx, cstat::MINDAMAGE), min);
                assert_eq!(bonus(ctx, stat::STRENGTH), 4);
            }

            // Dragon Talon resets both lists before applying only the primary claw.
            ctx.st.combat.current_skill.insert(unit, 255);
            assert_eq!(DamageHost::active_weapon(ctx, unit), None);
            let mut damage = Damage::default();
            calculate_offensive_damage(ctx, unit, CASTER, &mut damage, 1, 128);
            assert_eq!(damage.fire, 3 << 8);
            assert_eq!(bonus(ctx, cstat::MINDAMAGE), 7);
            assert_eq!(bonus(ctx, stat::STRENGTH), 4);

            // Rebuilding the equipment replaces the active lists, including the disabled claw.
            ctx.st.combat.current_skill.insert(unit, 254);
            ctx.st.combat.summon.equipment.get_mut(&unit).unwrap()[0].flags |= flag::DISABLED;
            ctx.refresh_monster_item_stats(unit, &data);
            assert_eq!(bonus(ctx, cstat::FIREMINDAM), 0);
            let mut damage = Damage::default();
            calculate_offensive_damage(ctx, unit, CASTER, &mut damage, 0, 128);
            assert_eq!(damage.fire, 5 << 8);
            assert_eq!(bonus(ctx, cstat::MINDAMAGE), 11);
            assert_eq!(bonus(ctx, stat::STRENGTH), 2);
        });
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn monster_melee_uses_the_equipped_two_handed_range_and_weapon_bonuses() {
    use crate::item::generate::{flag, mode};
    use crate::monster::damage::{DamageHost, calculate_physical_damage};

    let data = loot_data();
    let mut loot = crate::item::ground::Loot::new(data.clone(), 0);
    let guid = loot.place(&mut crate::path::CollisionMap::default(), *b"vou ", (100, 100), 1, true, None).unwrap();
    let mut weapon = loot.items[loot.find(guid).unwrap()].item.clone();
    weapon.mode = mode::CURSOR;
    let (mut area, ids) = class_area(0, &[], 100, &[(105, 100)]);
    let unit = ids[0];
    area.st.loot = Some(loot);
    area.with_ctx(|ctx| {
        ctx.um(unit).set(stat::MINDAMAGE, 2);
        ctx.um(unit).set(stat::MAXDAMAGE, 3);
        ctx.um(unit).set(stat::STRENGTH, 25);
        assert!(ctx.equip_item_to_body_loc(unit, weapon, 4, &data));
        ctx.um(unit).set(layer(ITYPE_WEAPON, cstat::ITEM_BONUS + 1), 25);
        assert_eq!(DamageHost::active_weapon(ctx, unit), Some(guid));
        assert_eq!(DamageHost::weapon_handedness(ctx, unit), 2);
        // The voulge uses full strength. With mastery, both bounds increase by half.
        let min = (ctx.u(unit).stat(cstat::SECONDARY_MINDAMAGE) << 8) * 3 / 2;
        let max = (ctx.u(unit).stat(cstat::SECONDARY_MAXDAMAGE) << 8) * 3 / 2;
        assert!(max > min && min > 0);
        for offset in [0, max - min - 1] {
            ctx.um(unit).seed = Seed::from_words(0, offset as u32);
            let damage = calculate_physical_damage(ctx, unit, true, None, 0, 0, 0, 0, 128);
            assert_eq!(damage, (min + offset) as u32);
        }

        ctx.st.combat.summon.equipment.get_mut(&unit).unwrap()[0].flags |= flag::DISABLED;
        ctx.refresh_monster_item_stats(unit, &data);
        assert_eq!(DamageHost::active_weapon(ctx, unit), None);
        ctx.um(unit).seed = Seed::from_words(0, 0);
        assert_eq!(calculate_physical_damage(ctx, unit, true, None, 0, 0, 0, 0, 128), 640);
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn monster_missiles_use_throw_damage_from_either_usable_arm() {
    use crate::item::generate::{flag, mode};

    let data = loot_data();
    let row = MissileRow { src_damage: 128, dmg_sym_per_calc: -1, e_dmg_sym_per_calc: -1, ..Default::default() };
    for arm in [4, 5] {
        let mut loot = crate::item::ground::Loot::new(data.clone(), 0);
        let guid = loot.place(&mut crate::path::CollisionMap::default(), *b"tax ", (100, 100), 1, true, None).unwrap();
        let mut axe = loot.items[loot.find(guid).unwrap()].item.clone();
        axe.mode = mode::CURSOR;
        let (mut area, ids) = class_area(0, &[], 100, &[(105, 100)]);
        let unit = ids[0];
        area.st.loot = Some(loot);
        area.with_ctx(|ctx| {
            ctx.um(unit).set(stat::MINDAMAGE, 100);
            ctx.um(unit).set(stat::MAXDAMAGE, 120);
            assert!(ctx.equip_item_to_body_loc(unit, axe, arm, &data));
            let min = ctx.u(unit).stat(cstat::ITEM_THROW_MINDAMAGE);
            let max = ctx.u(unit).stat(cstat::ITEM_THROW_MAXDAMAGE);
            assert!(min > 0 && max > min);
            let (damage, _) = ctx.evaluate_for(unit, &row, 0, 1);
            assert_eq!((damage.min, damage.max), (min << 8, max << 8));

            ctx.st.combat.summon.equipment.get_mut(&unit).unwrap()[0].flags |= flag::DISABLED;
            ctx.refresh_monster_item_stats(unit, &data);
            let (damage, _) = ctx.evaluate_for(unit, &row, 0, 1);
            assert_eq!((damage.min, damage.max), (100 << 8, 120 << 8));
        });
    }
}

/// Check empty and occupied slots, shield pairing and two-handed conflicts. Shadows can pair two
/// claws and classes 0x21C through 0x21E can pair weapons. Only shadows receive dual-wield item
/// stats.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn monster_equip_actions_follow_the_monster_branch() {
    use crate::item::equip::monster_equip_action;
    use crate::item::generate::mode as item_mode;
    let data = loot_data();
    let tables = &data.tables;
    let mut loot = crate::item::ground::Loot::new(data.clone(), 0);
    let mut make = |code: &[u8; 4]| {
        let guid = loot.place(&mut crate::path::CollisionMap::default(), *code, (100, 100), 1, true, None).unwrap();
        loot.items[loot.find(guid).unwrap()].item.clone()
    };
    let (katar, katar2, sword, sword2, shield, two, armor, armor2) =
        (make(b"ktr "), make(b"ktr "), make(b"ssd "), make(b"ssd "), make(b"buc "), make(b"2hs "), make(b"lea "), make(b"lea "));
    let worn = |item: &crate::item::generate::Item, loc: u8| {
        let mut item = item.clone();
        item.mode = item_mode::EQUIPMENT;
        item.body_loc = loc;
        item
    };
    let (right, left, torso) = (4u8, 5u8, 3u8);
    let golem = shared().rules.skills[90].summon;
    let cases: Vec<(&str, i32, Vec<crate::item::generate::Item>, u8, &crate::item::generate::Item, u8)> = vec![
        ("empty right", golem, vec![], right, &sword, 1),
        ("torso taken", golem, vec![worn(&armor, torso)], torso, &armor2, 5),
        ("shadow katars", 0x1A1, vec![worn(&katar, right)], left, &katar2, 1),
        ("master katars", 0x1A2, vec![worn(&katar, right)], left, &katar2, 1),
        ("shadow sword and katar", 0x1A1, vec![worn(&sword, right)], left, &katar2, 2),
        ("golem two swords", golem, vec![worn(&sword, right)], left, &sword2, 2),
        ("0x21C two swords", 0x21C, vec![worn(&sword, right)], left, &sword2, 1),
        ("golem sword and shield", golem, vec![worn(&sword, right)], left, &shield, 1),
        ("0x21C two-handed and shield", 0x21C, vec![worn(&two, right)], left, &shield, 2),
    ];
    let mut fails = Vec::new();
    for (name, class, items, loc, item, want) in cases {
        let got = monster_equip_action(tables, loc, item, &items, class);
        if got != want {
            fails.push(format!("{name}: {got} want {want}"));
        }
    }
    let dual: Vec<bool> = [0x1A0, 0x1A1, 0x1A2, 0x1A3, 0x21C].iter().map(|&c| crate::item::stats::monster_can_dual_wield(c)).collect();
    if dual != [false, true, true, false, false] {
        fails.push(format!("CanDualWield {dual:?}"));
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// Telekinesis checks squared range to static targets. A potion enters inventory, armor triggers
/// sound 0x13 and an object queues interaction.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn telekinesis_takes_items_and_operates_objects() {
    use super::skill_base::WorldSkillUse::Pickup;
    let rules = &shared().rules;
    let row = rules.skills[43];
    let data = loot_data();
    let (mut area, _) = class_area(1, &[(43, 1)], 20, &[(130, 130)]);
    let range = area.with_ctx(|ctx| ctx.skill_calc_value(CASTER, row.aurarangecalc, 43, 1));
    assert!(range > 1, "aurarange {range}");
    let mut loot = crate::item::ground::Loot::new(data.clone(), 0);
    let potion = loot.place(&mut crate::path::CollisionMap::default(), *b"hp1 ", (100 + range, 100), 1, true, None).unwrap();
    let armor = loot.place(&mut crate::path::CollisionMap::default(), *b"lea ", (100, 100 + range - 1), 1, true, None).unwrap();
    let far = loot.place(&mut crate::path::CollisionMap::default(), *b"hp1 ", (100 + range, 101), 1, true, None).unwrap();
    area.st.loot = Some(loot);
    let actual = |area: &Area, g: u32| area.st.loot.as_ref().and_then(|l| l.find(g).map(|i| l.items[i].item.pos));
    let mut fails = Vec::new();
    let cast = |area: &mut Area, item: Option<u32>, object: Option<u32>| {
        area.st.units[CASTER as usize].target = None;
        if let Some(g) = item {
            area.st.combat.summon.item_target.insert(CASTER, g);
        }
        if let Some(g) = object {
            area.st.combat.summon.object_target.insert(CASTER, g);
        }
        let ok = area.with_ctx(|ctx| ctx.sorc_start(CASTER, 43, 1));
        if ok {
            area.with_ctx(|ctx| ctx.sorc_do(CASTER, 43, 1));
        }
        area.st.combat.summon.item_target.remove(&CASTER);
        area.st.combat.summon.object_target.remove(&CASTER);
        ok
    };
    // The placement may move an item off a blocked cell; the range test uses the actual cell.
    let inside = |p: Option<(i32, i32)>| p.is_some_and(|p| (p.0 - 100).pow(2) + (p.1 - 100).pow(2) <= range * range);
    let (pp, ap, fp) = (actual(&area, potion), actual(&area, armor), actual(&area, far));
    if !cast(&mut area, Some(potion), None) == inside(pp) {
        fails.push(format!("potion at {pp:?}: start disagrees with range {range}"));
    }
    if inside(pp) && !area.st.combat.world_skill_uses.contains(&(0, Pickup(potion))) {
        fails.push(format!("potion not queued: {:?}", area.st.combat.world_skill_uses));
    }
    if !cast(&mut area, Some(armor), None) == inside(ap) {
        fails.push(format!("armor at {ap:?}: start disagrees with range {range}"));
    }
    if inside(ap) && area.st.combat.visits.get(&CASTER).and_then(|v| v.sound) != Some(0x13) {
        fails.push("armor: no event sound 0x13".into());
    }
    if area.st.combat.world_skill_uses.contains(&(0, Pickup(armor))) {
        fails.push("the armor was queued for pickup".into());
    }
    if cast(&mut area, Some(far), None) != inside(fp) {
        fails.push(format!("far potion at {fp:?}: start disagrees with range {range}"));
    }
    if fp.is_some_and(|p| (p.0 - 100).pow(2) + (p.1 - 100).pow(2) <= range * range) {
        fails.push(format!("the far potion at {fp:?} is in range {range}"));
    }
    area.st.combat.summon.set_skill_object(0x50, (100 - range + 1, 100), true);
    area.st.combat.summon.set_skill_object(0x51, (100 - range - 1, 100), true);
    if !cast(&mut area, None, Some(0x50)) || !area.st.combat.summon.object_operates.contains(&(CASTER, 0x50)) {
        fails.push(format!("object 0x50 not operated: {:?}", area.st.combat.summon.object_operates));
    }
    if cast(&mut area, None, Some(0x51)) || area.st.combat.summon.object_operates.contains(&(CASTER, 0x51)) {
        fails.push("object 0x51 out of range was operated".into());
    }
    assert!(fails.is_empty(), "{}\n{:?}", fails.join("\n"), unported_area(&area));
}

// TCP checks for equipment and item interactions.

fn state_off_wire(stream: &[Vec<u8>], unit_type: u8, guid: u32, state: u8) -> bool {
    stream.iter().any(|p| p.len() >= 7 && p[0] == 0xA9 && p[1] == unit_type && p[2..6] == guid.to_le_bytes() && p[6] == state)
}

/// The probe GUIDs of `ground` in placement order (the area's loot uses forced seed 0).
fn ground_guids(ground: &[([u8; 4], i32, i32, u32, Option<i32>)]) -> Vec<u32> {
    let mut probe = crate::item::ground::Loot::new(loot_data(), 0);
    ground.iter().map(|g| probe.place(&mut crate::path::CollisionMap::default(), g.0, (g.1, g.2), g.3, true, None).unwrap()).collect()
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn summon_reveal_sends_body_items_after_mode_in_equip_order() {
    use crate::item::{generate::{flag, mode as item_mode}, serialize::action};
    use d2_gs::d2gs_messages::ServerMessage;

    let data = loot_data();
    let game = crate::egress::frame::Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() };
    for (class, valkyrie, visible) in [(0, false, false), (0, true, true), (291, false, true), (417, false, true), (418, false, true)] {
        let (mut area, ids) = class_area(6, &[], 100, &[(105, 100)]);
        let unit = ids[0];
        let id = unit as usize;
        area.st.units[id].class_id = class;
        area.with_ctx(|ctx| ctx.set_state(unit, super::summon::STATE_VALKYRIE, valkyrie));
        let mut loot = crate::item::ground::Loot::new(data.clone(), 0);
        let mut expected = Vec::new();
        // Equip the left claw first so primary selection cannot depend on slot order.
        let slots: &[u8] = if matches!(class, 417 | 418) { &[5, 4, 11] } else { &[4] };
        for &slot in slots {
            let guid = loot.place(&mut crate::path::CollisionMap::default(), *b"ktr ", (100, 100), 1, true, None).unwrap();
            let mut item = loot.items[loot.find(guid).unwrap()].item.clone();
            item.mode = item_mode::CURSOR;
            area.with_ctx(|ctx| assert!(ctx.equip_item_to_body_loc(unit, item, slot, &data)));
            let worn = area.st.combat.summon.equipment[&unit].last().unwrap();
            assert_eq!(worn.pos, (i32::from(slot), 0));
            if visible && slot < 11 {
                expected.push((guid, if expected.is_empty() { 5 } else { 6 }));
            }
        }
        area.st.loot = Some(loot);
        for pending in [true, true, false] {
            if !pending {
                area.clear_update_data();
            }
            let packets = area.init_unit_packets(&game, 0, id);
            let mode = packets.iter().position(|p| matches!(wire::decode(p), Ok(Some((MonsterPacket::Stop { .. }, _))))).unwrap();
            let mut seen = Vec::new();
            for (at, packet) in packets.iter().enumerate().filter(|(_, p)| p[0] == 0x9D) {
                let ServerMessage::ItemOwned(item) = ServerMessage::decode(packet).unwrap() else { unreachable!() };
                assert_eq!(at, mode + 1 + seen.len());
                assert_eq!((item.owner_type, item.owner_id, item.action), (UNIT_MONSTER as u8, area.st.units[id].guid, action::EQUIP));
                let (equip, _) = d2_items::items::decode_item_packet(packet).unwrap().unwrap();
                assert_eq!(equip.item.flags.unwrap().0 & flag::RELOAD != 0, pending, "class {class}, item {}", item.item_id);
                seen.push((item.item_id, item.component));
            }
            assert_eq!(seen, expected, "class {class}, valkyrie {valkyrie}");
        }
    }
}

/// Check shadow equipment, Iron Golem item use, poison and Telekinesis with an observer and idle
/// client in each session.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn summon_items_poison_and_telekinesis_over_tcp() {
    use crate::item::generate::{flag as item_flag, mode as item_mode, stat as item_stat};
    use crate::item::serialize::action;
    use d2_gs::d2gs_messages::ServerMessage;
    use super::poison::PoisonEvent;
    use Step::{At, Item, Wait};
    let rules = &shared().rules;
    let data = loot_data();
    let mut fails: Vec<String> = Vec::new();

    // ---- Assassin: the shadows with real items ----
    let zombies = [(0x20, 112, 100)];
    let ground = vec![(*b"hp1 ", 90, 90, 1, None)];
    // The two Shadow summons share a 150-frame cooldown starting at the action marker.
    let steps = [At(268, 102, 98), Wait, Wait, Wait, Wait, Wait, Wait, At(279, 102, 102)];
    let run = session(6, b"Assassin", &steps, &zombies, 400, ground, katars);
    let mut monster_items = Vec::new();
    for shadow in [268usize, 279] {
        let class_id = rules.skills[shadow].summon;
        let owners: Vec<_> = run.report.summon_log.iter().filter_map(|e| match e {
            SummonEvent::Spawn { owner, class, guid, .. } if *class == class_id => Some((*owner, *guid)),
            _ => None,
        }).collect();
        let &[(CASTER, shadow_guid)] = owners.as_slice() else { panic!("expected one player cast of shadow {shadow}, got {owners:?}") };
        let units = units_of(&run, class_id);
        let equips: Vec<(UnitId, SummonItem, Option<u32>)> = run
            .report
            .summon_log
            .iter()
            .filter_map(|e| if let SummonEvent::Equip { unit, item, guid, .. } = e { units.contains(unit).then_some((*unit, *item, *guid)) } else { None })
            .collect();
        if equips.is_empty() {
            fails.push(format!("assassin: shadow {shadow} got no item requests"));
        }
        for (unit, request, guid) in equips {
            let Some(guid) = guid else {
                fails.push(format!("assassin: shadow {shadow} item {:?} not created", request));
                continue;
            };
            monster_items.push((shadow_guid, guid));
            let worn = run.report.monster_equipment.iter().find(|e| e.0 == unit).and_then(|e| e.1.iter().find(|i| i.guid == guid));
            let Some(worn) = worn else {
                fails.push(format!("assassin: shadow {shadow} item {guid:#x} not worn"));
                continue;
            };
            let code = data.tables.item(worn.class_id).map(|r| u32::from_le_bytes(r.code_bytes()));
            let max = worn.stat(item_stat::MAXDURABILITY);
            if worn.mode != item_mode::EQUIPMENT
                || worn.body_loc != request.loc
                || worn.flags & (item_flag::IDENTIFIED | super::summon::ITEMFLAG_MONSTER) != (item_flag::IDENTIFIED | super::summon::ITEMFLAG_MONSTER)
                || worn.stat(item_stat::DURABILITY) != max
                || code != Some(request.code)
            {
                fails.push(format!(
                    "assassin: shadow {shadow} item {guid:#x}: mode {} loc {} (want {}) flags {:#x} dur {}/{max} code {code:?} want {:#x}",
                    worn.mode, worn.body_loc, request.loc, worn.flags, worn.stat(item_stat::DURABILITY), request.code
                ));
            }
        }
        if !units.iter().any(|u| run.report.monster_item_stats.iter().any(|s| s.0 == *u)) {
            fails.push(format!("assassin: shadow {shadow} has no item stats"));
        }
    }
    for (stream, name) in [(&run.caster, "caster"), (&run.observer, "observer"), (&run.idle, "idle")] {
        let sent: Vec<_> = stream.iter().filter(|p| matches!(p[0], 0x9C | 0x9D)).filter_map(|p| {
            match ServerMessage::decode(p).unwrap() {
                ServerMessage::ItemOwned(item) if monster_items.iter().any(|&(_, guid)| guid == item.item_id) => {
                    assert_eq!((item.owner_type, item.action), (UNIT_MONSTER as u8, action::EQUIP));
                    Some((item.owner_id, item.item_id))
                }
                ServerMessage::ItemWorld(item) if monster_items.iter().any(|&(_, guid)| guid == item.item_id) => {
                    panic!("shadow item sent as a world item to the {name}")
                }
                _ => None,
            }
        }).collect();
        assert_eq!(sent, monster_items, "shadow equipment for the {name}");
    }

    // ---- Necromancer: Iron Golem from an item, Poison Nova on live zombies ----
    let code = metal_item_code(&data);
    let ground = vec![(code, 98, 104, 1, None)];
    let metal = ground_guids(&ground)[0];
    let zombies = [(0x20, 104, 100), (0x21, 100, 105), (0x22, 96, 100)];
    let steps = [Item(90, metal), At(92, 100, 100)];
    let run = session(2, b"Necro", &steps, &zombies, 400, ground, no_arms);
    let golems = units_of(&run, rules.skills[90].summon);
    let body = data.tables.item(data.tables.class_from_code(u32::from_le_bytes(code)).unwrap()).map(|r| data.tables.item_type_row(r.item_type()).unwrap().body().1);
    let worn = run.report.monster_equipment.iter().filter(|e| golems.contains(&e.0)).flat_map(|e| e.1.iter()).find(|i| i.guid == metal);
    if worn.map(|i| (i.mode, i.body_loc)) != body.map(|b| (item_mode::EQUIPMENT, b)) {
        fails.push(format!("necro: golem item {:?} want loc {body:?}; golems {golems:?}", worn.map(|i| (i.mode, i.body_loc))));
    }
    if run.report.ground_items.iter().any(|g| g.0 == metal) {
        fails.push("necro: the golem's item stayed on the ground".into());
    }
    let applied: Vec<(UnitId, i32, i32)> = run
        .report
        .poison_log
        .iter()
        .filter_map(|e| if let PoisonEvent::Apply { victim, rate, until, created: true, .. } = e { Some((*victim, *rate, *until)) } else { None })
        .collect();
    if applied.is_empty() {
        fails.push(format!("necro: Poison Nova applied no poison: {:?}", run.report.poison_log));
    }
    for (victim, rate, until) in &applied {
        if *rate <= 0 || *until <= 0 {
            fails.push(format!("necro: poison on {victim}: rate {rate} until {until}"));
        }
    }
    let poisoned: BTreeSet<u32> = zombies.iter().map(|z| z.0).filter(|&g| state_on_wire(&run.observer, 1, g, 2)).collect();
    if poisoned.is_empty() {
        fails.push("necro: the poison state reached the observer on no zombie".into());
    }
    for &g in &poisoned {
        if !state_on_wire(&run.idle, 1, g, 2) {
            fails.push(format!("necro: the idle client never saw the poison on {g:#x}"));
        }
        if !state_off_wire(&run.observer, 1, g, 2) {
            fails.push(format!("necro: the poison on {g:#x} never ended on the observer"));
        }
        if let Some(m) = run.report.monsters.iter().find(|m| m.0 == g)
            && m.2 >= m.3
        {
            fails.push(format!("necro: poisoned zombie {g:#x} kept full life {}/{}", m.2, m.3));
        }
    }
    let poison_unported: Vec<&str> = unported(&run.report).into_iter().filter(|w| w.contains("Poison") || w.contains("poison")).collect();
    if !poison_unported.is_empty() {
        fails.push(format!("necro: unported poison steps {poison_unported:?}"));
    }

    // ---- Sorceress: Telekinesis on a potion and an armor ----
    let ground = vec![(*b"hp1 ", 102, 100, 1, None), (*b"lea ", 100, 102, 1, None), (*b"gcv ", 100, 112, 1, None)];
    let guids = ground_guids(&ground);
    let (potion, armor, gem) = (guids[0], guids[1], guids[2]);
    let steps = [Item(43, potion), Item(43, armor), Step::Pick(gem)];
    let run = session(1, b"Sorc", &steps, &[(0x20, 130, 130)], 400, ground, no_arms);
    if !run.report.telekinesis_picks.contains(&(0, potion)) {
        fails.push(format!("sorc: the potion was not picked: {:?}", run.report.telekinesis_picks));
    }
    if run.report.ground_items.iter().any(|g| g.0 == potion) || !run.report.carried.iter().any(|c| c.0 == 0 && c.1 == potion) {
        fails.push("sorc: the potion is not in the caster's inventory".into());
    }
    if !run.report.ground_items.iter().any(|g| g.0 == armor) || run.report.telekinesis_picks.iter().any(|p| p.1 == armor) {
        fails.push("sorc: the armor left the ground".into());
    }
    let sound = |stream: &[Vec<u8>]| stream.iter().any(|p| p.len() == 8 && p[0] == 0x2C && p[1] == 0 && p[2..6] == ARCHER_GUID.to_le_bytes() && p[6..8] == [0x13, 0]);
    if !sound(&run.caster) {
        fails.push("sorc: no event sound 0x13 on the caster".into());
    }
    if sound(&run.observer) || sound(&run.idle) {
        fails.push("sorc: the event sound reached another client".into());
    }
    if !run.caster.iter().any(|p| matches!(p[0], 0x9C | 0x9D) && p.len() >= 8 && u32::from_le_bytes(p[4..8].try_into().unwrap()) == potion) {
        fails.push("sorc: no item packet for the picked potion on the caster".into());
    }
    // Other clients see movement toward the distant gem and a neutral update on arrival. The
    // owner receives neither.
    let toward = |p: &Vec<u8>| p.len() == 16 && p[0] == 0x10 && p[1] == 0 && p[2..6] == ARCHER_GUID.to_le_bytes() && matches!(p[6], 0 | 0x18) && p[7] == 4 && p[8..12] == gem.to_le_bytes();
    let stop = |p: &Vec<u8>| p.len() == 13 && p[0] == 0x0D && p[1] == 0 && p[2..6] == ARCHER_GUID.to_le_bytes() && p[6] == 7 && p[11] == 0;
    for (stream, name) in [(&run.observer, "observer"), (&run.idle, "idle")] {
        let first = stream.iter().position(toward);
        let after = first.and_then(|at| stream[at..].iter().position(stop));
        if first.is_none() || after.is_none() {
            fails.push(format!("sorc: the {name} missed the walk to the gem (0x10 {first:?}, then 0x0D/7 {after:?})"));
        }
    }
    if run.caster.iter().any(|p| toward(p) || stop(p)) {
        fails.push("sorc: the owner got its own move message".into());
    }
    if !run.report.carried.iter().any(|c| c.0 == 0 && c.1 == gem) {
        fails.push("sorc: the gem was not picked after the walk".into());
    }
    assert!(fails.is_empty(), "{}\nsorc unported {:?}", fails.join("\n"), unported(&run.report).into_iter().collect::<BTreeSet<_>>());
}

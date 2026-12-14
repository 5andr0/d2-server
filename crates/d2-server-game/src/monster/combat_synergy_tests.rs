//! Missile synergies, Mind Blast conversion, item effects, targeted throws and monster attacks.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

use super::inventory_moves::{LOOT_SEED, carry, equipped, loot_data};
use super::mon_skill_tests::installed_rules;
use super::summon_tests::summon_classes;
use super::*;
use crate::item::affix::ModList;
use crate::item::skill_select::OWN;
use crate::monster::damage::Damage;
use crate::monster::encounter::{Command, EncounterHost, EncounterReport, LootConfig, serve_level_encounter};
use crate::monster::live::combat::{
    MissileRow, Owner, SourceUnit, cstat, evaluate_missile_formula_with, item_events, missile, mon_skill as ms, pmode, skill,
    skill_cast, skill_sor, summon::montype,
};
use crate::monster::live::unit_queue::QueuedMsg;
use crate::monster::live::{Event, SpawnSpec, mode};
use crate::monster::monstats::MonStatsTable;

const MIND_BLAST: i32 = 273;
const FIRE_BOLT: i32 = 36;
const FROST_NOVA: i32 = 44;
const NOVA: i32 = 48;
const INFERNO: i32 = 41;
const STATE_CONVERSION: u32 = 53;
const STATE_UNINTERRUPTABLE: u32 = 54;
const STAT_ITEM_SKILLONHIT: u32 = 198;
const STAT_ITEM_SKILLONGETHIT: u32 = 201;
const STAT_ITEM_SKILLONDEATH: u32 = 197;
const STAT_ITEM_SKILLONLEVELUP: u32 = 199;
const STAT_ITEM_CRUSHINGBLOW: u32 = 136;
const STAT_ITEM_OPENWOUNDS: u32 = 135;
const STAT_ITEM_DAMAGETOMANA: u32 = 114;
const STAT_ITEM_FREEZE: u32 = 134;
const STAT_ITEM_ATTACKERTAKESDAMAGE: u32 = 78;
const STAT_ITEM_KNOCKBACK: u32 = 81;
const STAT_ITEM_SLOW: u32 = 150;
const STAT_ITEM_RESTINPEACE: u32 = 108;
const STAT_ITEM_REANIMATE: u32 = 155;

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn ground_pickup_grants_damage_to_mana_once_only_when_auto_equipped() {
    use super::inventory_moves::loot_area;
    use crate::item::generate::{flag, mode as imode};
    use crate::item::pickup::{PAGE_INVENTORY, Status, UNIT_ITEM};
    use d2_gs::item_commands::BodyLoc::Head;

    for occupied in [true, false] {
        let (mut area, _) = loot_area(&[]);
        area.st.rules.expansion = false;
        let zombie = area.st.units.iter().find(|u| u.guid == ZOMBIE_GUID).unwrap().id;
        let mut game = crate::egress::frame::Game { clients: vec![placed_archer()], ..Default::default() };
        let vitals = game.clients[0].unit.as_mut().unwrap();
        vitals.mana = 2 << 8;
        vitals.max_mana = 22 << 8;
        let loot = area.st.loot.as_mut().unwrap();
        if occupied {
            carry(loot, b"cap ", equipped(Head as u8));
        }
        let guid = loot.place(&mut area.st.map, *b"cap ", (100, 101), 1, false, None).unwrap();
        let index = loot.find(guid).unwrap();
        let cap = &mut loot.items[index].item;
        cap.flags |= flag::IDENTIFIED;
        let mut mods = ModList { flags: 0x40, ..Default::default() };
        mods.set(STAT_ITEM_DAMAGETOMANA, 0, 50);
        cap.mods.push(mods);
        loot.clear_update_data();

        assert_eq!(area.interact(&mut game, 0, u32::from(UNIT_ITEM), guid, false), Some(Status::Ok));
        let inventory = area.st.loot.as_mut().unwrap().inventory(0);
        let cap = inventory.items.iter().find(|item| item.guid == guid).unwrap();
        if occupied {
            assert_eq!((cap.mode, cap.page), (imode::CONTAINER, PAGE_INVENTORY));
        } else {
            assert_eq!((cap.mode, cap.body_loc), (imode::EQUIPMENT, Head as u8));
        }
        assert_eq!(area.st.units[0].stat(STAT_ITEM_DAMAGETOMANA), if occupied { 0 } else { 50 });
        assert_eq!(area.st.units[0].stat(cstat::MANA), 2 << 8);

        // The first hit precedes any event refresh. A later refresh must not double the gain.
        for hits in 1..=2 {
            if hits == 2 {
                item_events::sync_player_item_events(&mut area.st, 0);
            }
            let mut hit = Damage { result_flags: 5, hit_flags: 0x20, dmg_total: 2 << 8, ..Damage::default() };
            area.with_ctx(|ctx| ctx.dispatch_sorc_events(1, 0, skill_sor::Other::Unit(zombie), Some(&mut hit)));
            let expected = if occupied { 2 } else { 2 + hits };
            assert_eq!(area.st.units[0].stat(cstat::MANA), expected << 8, "occupied={occupied}, hits={hits}");
        }
    }
}

/// Check physical and elemental synergy, source missile damage, parameter codes 0x13..=0x1B and the
/// four formula methods.
#[test]
fn missile_synergy_srcmissdmg_and_calc_vectors() {
    // Opcodes 7, 4 and 1 push a signed literal, read a parameter and call a method. Opcodes 16 and
    // 18 add and multiply, and 0 returns the top value. The first two expressions multiply skill
    // levels by five. Offsets 48..75 encode each damage parameter in three bytes.
    let mut miss_code = vec![
        // 0..12: skill(36, 16) * 5
        7, 36, 7, 16, 1, 3, 7, 5, 18, 0, 0, 0,
        // 12..24: skill(47, 16) * 5
        7, 47, 7, 16, 1, 3, 7, 5, 18, 0, 0, 0,
        // 24..32: rand(10, 20)
        7, 10, 7, 20, 1, 2, 0, 0,
        // 32..40: min(15, 7)
        7, 15, 7, 7, 1, 0, 0, 0,
        // 40..48: max(15, 7)
        7, 15, 7, 7, 1, 1, 0, 0,
    ];
    let param_base = miss_code.len() as u32;
    for code in 0x13u8..=0x1Bu8 {
        miss_code.extend_from_slice(&[4, code, 0]);
    }

    let row = MissileRow {
        min_damage: 10,
        max_damage: 20,
        hit_shift: 8,
        dmg_sym_per_calc: 0,
        etype: 1, // Fire
        emin: 8,
        emax: 16,
        elen: 25,
        e_lev_len: [5, 10, 15],
        e_dmg_sym_per_calc: 12,
        flags: 0x100, // Enable mastery with bit 0 of flag byte 1.
        ..MissileRow::default()
    };

    let mut skill_eval = |e_skill: i32, param_id: u8| -> i32 {
        assert_eq!(param_id, 16);
        match e_skill {
            36 => 10,
            47 => 5,
            _ => 0,
        }
    };

    // Physical synergy raises 10-20 by 50 percent. Fire synergy raises 8-16 by 25 percent before 50
    // percent mastery. Both end at 3840-7680 in fixed point. Duration is 25 + 7 * 5 + 2 * 10 = 80.
    let read_owner = |id: u32| if id == cstat::PASSIVE_FIRE_MASTERY { 50 } else { 0 };
    let owner = Owner { stat: &read_owner, class: 1, weapon: None, other: None, bonus: [0; 3], skill: None, merc: false };
    let mut seed = Seed::from_words(0x12345678, 666);
    let dmg = evaluate_missile_formula_with(&row, 10, &owner, &mut seed, Some(&miss_code), Some(&mut skill_eval), None);
    assert_eq!(dmg.min, 15 << 8, "DmgSymPerCalc +50% on MinDamage 10");
    assert_eq!(dmg.max, 30 << 8, "DmgSymPerCalc +50% on MaxDamage 20");
    assert_eq!(dmg.fire_min, 3840, "EDmgSymPerCalc +25% then Fire Mastery +50% on EMin 8");
    assert_eq!(dmg.fire_max, 7680, "EDmgSymPerCalc +25% then Fire Mastery +50% on EMax 16");
    assert_eq!(dmg.fire_len, 80, "GetElementalLength at level 10");

    // Codes 0x13..=0x1B expose elemental bounds 10-20, duration 80 and physical bounds 15-30 at
    // level ten, with both whole and fixed-point damage values.
    let expected_params = [10, 20, 80, 2560, 5120, 15, 30, 3840, 7680];
    for (idx, &want) in expected_params.iter().enumerate() {
        let got = skill_cast::missile_calc_with(&miss_code, param_base + (idx as u32) * 3, &row, 10, None, Some(&mut skill_eval));
        assert_eq!(got, want, "GetSpecialParamValue code {:#x}", 0x13 + idx);
    }

    // Test the minimum, maximum, random and skill methods in index order.
    assert_eq!(skill_cast::missile_calc_with(&miss_code, 32, &row, 1, None, None), 7);
    assert_eq!(skill_cast::missile_calc_with(&miss_code, 40, &row, 1, None, None), 15);
    assert_eq!(skill_cast::missile_calc_with(&miss_code, 0, &row, 1, None, Some(&mut skill_eval)), 50);
    let mut rseed = Seed::from_words(0xCAFEBABE, 666);
    let mut model_seed = rseed.clone();
    let expected_rand = (model_seed.draw_below(20 - 10 + 1) as i32) + 10;
    let got_rand = skill_cast::missile_calc_with(&miss_code, 24, &row, 1, Some(&mut rseed), None);
    assert_eq!(got_rand, expected_rand, "GetRandomNumberInRange(10, 20) matches RandomRandomNumberSelector");
    assert_eq!(rseed, model_seed, "rand consumed exact seed draw");

    // Check damage inherited from a source missile.
    let sub_row = MissileRow {
        src_damage: 0,
        src_miss_dmg: 64, // 50% of source missile
        dmg_sym_per_calc: -1,
        e_dmg_sym_per_calc: -1,
        hit_shift: 8,
        min_damage: 2,
        max_damage: 4,
        ..MissileRow::default()
    };
    let parent_read = |id: u32| match id {
        cstat::MINDAMAGE => 10 << 8,
        cstat::MAXDAMAGE => 20 << 8,
        cstat::DAMAGEPERCENT => 40,
        cstat::ITEM_MINDAMAGE_PERCENT => 10,
        cstat::ITEM_MAXDAMAGE_PERCENT => 25,
        cstat::ITEM_DEMONDAMAGE_PERCENT => 30,
        cstat::ITEM_UNDEADDAMAGE_PERCENT => 15,
        cstat::ITEM_DAMAGETARGETAC => 5,
        cstat::FIREMINDAM => 1024,
        cstat::FIREMAXDAM => 2048,
        cstat::PASSIVE_CRITICAL_STRIKE => 100,
        _ => 0,
    };
    let mut parent_seed = Seed::from_words(0x7777, 666);
    let mut owner_seed = Seed::from_words(0x1111, 666);
    let empty_owner = |_: u32| 0;
    let owner2 = Owner { stat: &empty_owner, class: 0, weapon: None, other: None, bonus: [0; 3], skill: None, merc: false };
    let d2 = evaluate_missile_formula_with(
        &sub_row,
        1,
        &owner2,
        &mut owner_seed,
        None,
        None,
        Some(SourceUnit { stat: &parent_read, seed: &mut parent_seed }),
    );
    assert_eq!(d2.flags & 1, 0, "SrcMissDmg does not set weapon flag 1");
    assert_eq!(d2.flags & 2, 2, "HasBonusStats(nullptr, pUnit2) sets bonus flag 2");
    assert_eq!(d2.min, ((10 << 8) * 64) / 128 + (2 << 8), "SrcMissDmg physical min (no extra <<8) + row MinDamage");
    assert_eq!(d2.max, ((20 << 8) * 64) / 128 + (4 << 8), "SrcMissDmg physical max (no extra <<8) + row MaxDamage");
    assert_eq!(d2.dmg_pct, 65, "damagepercent 40 + max(10, 25)");
    assert_eq!(d2.demon_pct, 30);
    assert_eq!(d2.undead_pct, 15);
    assert_eq!(d2.target_ac, 5);
    assert_eq!(d2.fire_min, (1024 * 64) / 128, "AddStatsToDamage(shift=0) then CalculateFinalDamage(64)");
    assert_eq!(d2.fire_max, (2048 * 64) / 128);
    assert_eq!(owner_seed, Seed::from_words(0x1111, 666), "owner seed untouched on SrcMissDmg path");

    // Check the five Open Wounds regeneration tiers and player multiplier.
    assert_eq!(item_events::open_wounds_hp_regen(1), 0);
    assert_eq!(item_events::open_wounds_hp_regen(15), 14 * 9);
    assert_eq!(item_events::open_wounds_hp_regen(30), 14 * 9 + 15 * 18);
    assert_eq!(item_events::open_wounds_hp_regen(60), 14 * 9 + 15 * 18 + 15 * 27 + 15 * 36);
    assert_eq!(item_events::open_wounds_hp_regen(70), 14 * 9 + 15 * 18 + 15 * 27 + 15 * 36 + 10 * 45);
    assert_eq!(item_events::player_multiplier(1), 0);
    assert_eq!(item_events::player_multiplier(2), 50);
    assert_eq!(item_events::player_multiplier(8), 350);
    assert_eq!(item_events::player_multiplier(10), 400);
}

#[test]
fn crushing_blow_uses_spawn_playercount_independently_of_sockets() {
    use crate::item::generate::stat::ITEM_NUMSOCKETS;

    let mut area = crate::monster::live_tests::kill_award_area();
    let mut rules = CombatRules::default();
    rules.summon.stat_events.resize(STAT_ITEM_CRUSHINGBLOW as usize + 1, [0; 4]);
    rules.summon.stat_events[STAT_ITEM_CRUSHINGBLOW as usize] = [5, 6, 16, 16];
    area.st.combat.rules = Some(rules);
    area.st.units[0].item_stats.insert(STAT_ITEM_CRUSHINGBLOW << 16, 100);
    item_events::register_stat_item_event(&mut area.st, 0, STAT_ITEM_CRUSHINGBLOW, 0);

    area.remove_player(1);
    let victim = &mut area.st.units[2];
    victim.item_stats.insert(ITEM_NUMSOCKETS << 16, 3);
    assert_eq!(victim.stat(194), 3);
    assert_eq!(victim.stat(100), 2);
    // Two players at spawn increase the melee divisor from four to six. Missiles double it.
    for (kind, remaining) in [(5, 100), (6, 110)] {
        area.st.units[2].set(stat::HITPOINTS, 120 << 8);
        let result = area.with_ctx(|ctx| ctx.dispatch_sorc_events(kind, 0, skill_sor::Other::Unit(2), None));
        assert_eq!(result, 1);
        assert_eq!(area.st.units[2].stat(stat::HITPOINTS), remaining << 8);
        assert_eq!(area.st.units[2].stat(ITEM_NUMSOCKETS), 3);
    }
}

/// Check Mind Blast conversion and triggered item effects with the installed tables.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn mind_blast_can_switch_ai_and_item_event_vectors() {
    let zombie_rules = installed_rules(0);
    let andariel_rules = installed_rules(156);
    let game = crate::egress::frame::Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() };
    let spawns = [
        SpawnSpec { guid: 0x20, x: 102, y: 100, seed: (1, 666), room: 1, class: Some(0), creation_level: None },
        SpawnSpec { guid: 0x21, x: 103, y: 100, seed: (2, 666), room: 1, class: Some(156), creation_level: None },
        SpawnSpec { guid: 0x22, x: 104, y: 100, seed: (3, 666), room: 1, class: Some(0), creation_level: None },
        SpawnSpec { guid: 0x23, x: 105, y: 100, seed: (4, 666), room: 1, class: Some(0), creation_level: None },
    ];
    let mut area = Area::with_classes(
        zombie_rules.clone(),
        vec![zombie_rules, andariel_rules],
        &game,
        &[archer_spec()],
        &spawns,
        Default::default(),
    );
    area.st.rules.states = super::sorc::installed_states().clone();
    area.st.combat.rules = Some(shared().rules.clone());
    area.st.units[0].class = 6; // Assassin
    area.st.units[0].class_id = 6;
    area.st.units[0].set(stat::LEVEL, 30);
    area.st.units[0].set(cstat::MAXMANA, 500 << 8);
    area.st.units[0].set(cstat::MANA, 100 << 8);
    area.st.units[0].set(stat::MAXHP, 500 << 8);
    area.st.units[0].set(stat::HITPOINTS, 200 << 8);
    area.st.combat.skill_levels.insert(0, [(MIND_BLAST, 10)].into());

    let z_ok = area.st.units.iter().find(|u| u.guid == 0x20).unwrap().id;
    let boss = area.st.units.iter().find(|u| u.guid == 0x21).unwrap().id;
    let z_uniq = area.st.units.iter().find(|u| u.guid == 0x22).unwrap().id;
    let z_unint = area.st.units.iter().find(|u| u.guid == 0x23).unwrap().id;

    // Mind Blast uses AI state 0xB and checks target eligibility.
    area.with_ctx(|ctx| ctx.set_monster_data_flags(z_uniq, montype::UNIQUE, true));
    area.with_ctx(|ctx| ctx.set_state(z_unint, STATE_UNINTERRUPTABLE, true));
    let seed_before = area.st.units[0].seed.clone();
    assert!(!area.with_ctx(|ctx| ctx.mind_blast_convert(boss, 0, 100, 100, 10)), "boss refused");
    assert!(!area.with_ctx(|ctx| ctx.mind_blast_convert(z_uniq, 0, 100, 100, 10)), "unique refused");
    assert!(!area.with_ctx(|ctx| ctx.mind_blast_convert(z_unint, 0, 100, 100, 10)), "uninterruptable refused");
    assert_eq!(area.st.units[0].seed, seed_before, "refused Mind Blast targets draw no caster seed");
    assert!(area.with_ctx(|ctx| ctx.mind_blast_convert(z_ok, 0, 100, 100, 10)), "switchable zombie1 converts");
    assert!(area.st.units[z_ok as usize].states.get(STATE_CONVERSION), "STATE_conversion set");

    // Expect no unsupported events from Mind Blast.
    assert!(area.st.events.iter().all(|e| !matches!(e, Event::Unported { .. })), "unported: {:?}", area.st.events);

    // Exercise item effects while the unique monster is alive and hostile.
    area.with_ctx(|ctx| ctx.set_monster_data_flags(z_uniq, montype::UNIQUE, false));
    area.st.units[z_uniq as usize].set(stat::MAXHP, 1000 << 8);
    area.st.units[z_uniq as usize].set(stat::HITPOINTS, 1000 << 8);
    area.st.units[z_uniq as usize].set(stat::LEVEL, 10);

    // Damage to mana converts half of 100 damage to 50 mana (function 13, event 1).
    area.st.units[0].item_stats.insert(STAT_ITEM_DAMAGETOMANA << 16, 50);
    item_events::register_stat_item_event(&mut area.st, 0, STAT_ITEM_DAMAGETOMANA, 0);
    let mut hit = Damage { result_flags: 5, hit_flags: 0x20, dmg_total: 100 << 8, ..Damage::default() };
    assert_eq!(area.with_ctx(|ctx| ctx.dispatch_sorc_events(1, 0, skill_sor::Other::Unit(z_uniq), Some(&mut hit))), 1);
    assert_eq!(area.st.units[0].stat(cstat::MANA), 150 << 8, "DamageToMana added 50% of dmg_total");

    // Thorns deals 20 damage to the attacker (function 6, event 1).
    let z_hp_before = area.st.units[z_uniq as usize].stat(stat::HITPOINTS);
    area.st.units[0].item_stats.insert(STAT_ITEM_ATTACKERTAKESDAMAGE << 16, 20);
    item_events::register_stat_item_event(&mut area.st, 0, STAT_ITEM_ATTACKERTAKESDAMAGE, 0);
    area.with_ctx(|ctx| ctx.dispatch_sorc_events(1, 0, skill_sor::Other::Unit(z_uniq), Some(&mut hit)));
    assert_eq!(area.st.units[z_uniq as usize].stat(stat::HITPOINTS), z_hp_before - (20 << 8), "AttackerTakesDamage dealt 20<<8");

    // Crushing Blow removes a quarter of a normal monster's life at zero resistance (function 16,
    // event 5).
    let hp_pre_cb = area.st.units[z_uniq as usize].stat(stat::HITPOINTS);
    area.st.units[0].item_stats.insert(STAT_ITEM_CRUSHINGBLOW << 16, 100);
    item_events::register_stat_item_event(&mut area.st, 0, STAT_ITEM_CRUSHINGBLOW, 0);
    let mut cb_dmg = Damage { result_flags: 1, hit_flags: 0x20, ..Damage::default() };
    area.with_ctx(|ctx| ctx.dispatch_sorc_events(5, 0, skill_sor::Other::Unit(z_uniq), Some(&mut cb_dmg)));
    assert_eq!(area.st.units[z_uniq as usize].stat(stat::HITPOINTS), hp_pre_cb - hp_pre_cb / 4, "Crushing Blow removed 1/4 HP");

    // Open Wounds (function 15, event 5) applies state 62 with negative regeneration for 200
    // frames.
    area.st.units[0].item_stats.insert(STAT_ITEM_OPENWOUNDS << 16, 100);
    item_events::register_stat_item_event(&mut area.st, 0, STAT_ITEM_OPENWOUNDS, 0);
    area.with_ctx(|ctx| ctx.dispatch_sorc_events(5, 0, skill_sor::Other::Unit(z_uniq), Some(&mut cb_dmg)));
    assert!(area.st.units[z_uniq as usize].states.get(item_events::STATE_OPENWOUNDS), "Open Wounds state set");

    // Slow Target applies 60 percent slow and state 24 to a normal monster (function 19, event 5).
    area.st.units[0].item_stats.insert(STAT_ITEM_SLOW << 16, 60);
    item_events::register_stat_item_event(&mut area.st, 0, STAT_ITEM_SLOW, 0);
    area.with_ctx(|ctx| ctx.dispatch_sorc_events(5, 0, skill_sor::Other::Unit(z_uniq), Some(&mut cb_dmg)));
    assert!(area.st.units[z_uniq as usize].states.get(item_events::STATE_SLOWED), "Slow Target state set");

    // Successful knockback sets result bit 8 (function 7, event 5).
    area.st.units[0].item_stats.insert(STAT_ITEM_KNOCKBACK << 16, 1);
    item_events::register_stat_item_event(&mut area.st, 0, STAT_ITEM_KNOCKBACK, 0);
    let mut kb_hit = false;
    for _ in 0..16 {
        let mut d = Damage { result_flags: 1, hit_flags: 0x20, ..Damage::default() };
        area.with_ctx(|ctx| ctx.dispatch_sorc_events(5, 0, skill_sor::Other::Unit(z_uniq), Some(&mut d)));
        if d.result_flags & 8 != 0 {
            kb_hit = true;
            break;
        }
    }
    assert!(kb_hit, "Knockback set result_flags |= 8");

    // A high freeze level applies state 1 (function 14, event 5).
    area.st.units[0].item_stats.insert(STAT_ITEM_FREEZE << 16, 10);
    item_events::register_stat_item_event(&mut area.st, 0, STAT_ITEM_FREEZE, 0);
    area.with_ctx(|ctx| ctx.dispatch_sorc_events(5, 0, skill_sor::Other::Unit(z_uniq), Some(&mut cb_dmg)));
    assert!(area.st.units[z_uniq as usize].states.get(1), "Freeze Target froze monster");

    // Rest in Peace applies state 172 (function 29, event 9).
    area.st.units[0].item_stats.insert(STAT_ITEM_RESTINPEACE << 16, 1);
    item_events::register_stat_item_event(&mut area.st, 0, STAT_ITEM_RESTINPEACE, 0);
    area.with_ctx(|ctx| ctx.dispatch_sorc_events(9, 0, skill_sor::Other::Unit(z_uniq), None));
    assert!(area.st.units[z_uniq as usize].states.get(item_events::STATE_RESTINPEACE), "Rest In Peace state set");

    // Trigger Frost Nova on attack, Nova when struck and on death, and Fire Bolt on level gain.
    let ctc_hit_param = ((FROST_NOVA as u16) << 6) | 3;
    let ctc_gethit_param = ((NOVA as u16) << 6) | 2;
    let ctc_death_param = ((NOVA as u16) << 6) | 5;
    let ctc_lvlup_param = ((FIRE_BOLT as u16) << 6) | 4;
    area.st.units[0].item_stats.insert((STAT_ITEM_SKILLONHIT << 16) | u32::from(ctc_hit_param), 100);
    item_events::register_stat_item_event(&mut area.st, 0, STAT_ITEM_SKILLONHIT, ctc_hit_param);
    area.st.units[0].item_stats.insert((STAT_ITEM_SKILLONGETHIT << 16) | u32::from(ctc_gethit_param), 100);
    item_events::register_stat_item_event(&mut area.st, 0, STAT_ITEM_SKILLONGETHIT, ctc_gethit_param);
    area.st.units[0].item_stats.insert((STAT_ITEM_SKILLONDEATH << 16) | u32::from(ctc_death_param), 100);
    item_events::register_stat_item_event(&mut area.st, 0, STAT_ITEM_SKILLONDEATH, ctc_death_param);
    area.st.units[0].item_stats.insert((STAT_ITEM_SKILLONLEVELUP << 16) | u32::from(ctc_lvlup_param), 100);
    item_events::register_stat_item_event(&mut area.st, 0, STAT_ITEM_SKILLONLEVELUP, ctc_lvlup_param);
    area.st.units[0].queue.clear();
    let mana_before_ctc = area.st.units[0].stat(cstat::MANA);
    let mut strike = Damage { result_flags: 5, hit_flags: 0x20, ..Damage::default() };
    area.with_ctx(|ctx| ctx.dispatch_sorc_events(5, 0, skill_sor::Other::Unit(z_uniq), Some(&mut strike)));
    area.with_ctx(|ctx| ctx.dispatch_sorc_events(1, 0, skill_sor::Other::Unit(z_uniq), Some(&mut strike)));
    area.with_ctx(|ctx| ctx.dispatch_sorc_events(10, 0, skill_sor::Other::Unit(z_uniq), Some(&mut strike)));
    // A walk after a point cast replaces the path target but leaves the old skill cursor.
    area.st.combat.sorc.cursor.insert(0, (95, 98));
    area.st.units[0].path.walk_target = [108, 103];
    area.with_ctx(|ctx| ctx.dispatch_sorc_events(12, 0, skill_sor::Other::None, None));
    assert_eq!(area.st.combat.sorc.cursor[&0], (95, 98));
    assert_eq!(area.st.units[0].stat(cstat::MANA), mana_before_ctc, "CtC procs spend no mana");
    let has_99_fnova = area.st.units[0].queue.iter().any(|m| {
        matches!(m, QueuedMsg::CastOnUnit { skill, level, .. } if *skill == FROST_NOVA as u16 && *level == 3)
    });
    let has_99_nova = area.st.units[0].queue.iter().any(|m| {
        matches!(m, QueuedMsg::CastOnUnit { skill, level, .. } if *skill == NOVA as u16 && *level == 2)
    });
    let has_99_death = area.st.units[0].queue.iter().any(|m| {
        matches!(m, QueuedMsg::CastOnUnit { skill, level, .. } if *skill == NOVA as u16 && *level == 5)
    });
    let has_9a_fbolt = area.st.units[0].queue.iter().any(|m| {
        matches!(m, QueuedMsg::CastAtPoint { skill, level: 4, x: 108, y: 103, item_effect: 0 } if *skill == FIRE_BOLT as u32)
    });
    assert!(has_99_fnova, "CtC on Striking queued 0x99 Frost Nova lvl 3: {:?}", area.st.units[0].queue);
    assert!(has_99_nova, "CtC When Struck queued 0x99 Nova lvl 2: {:?}", area.st.units[0].queue);
    assert!(has_99_death, "CtC on Death queued 0x99 Nova lvl 5: {:?}", area.st.units[0].queue);
    assert!(has_9a_fbolt, "CtC on Level-Up queued 0x9A Fire Bolt lvl 4: {:?}", area.st.units[0].queue);

    // Function 31 schedules reanimation for event 0xD. Rest in Peace blocks the first corpse while
    // the unmarked corpse revives.
    area.st.units[0].item_stats.insert((STAT_ITEM_REANIMATE << 16) | 0, 100); // Reanimate as class 0 (zombie1)
    item_events::register_stat_item_event(&mut area.st, 0, STAT_ITEM_REANIMATE, 0);
    let units_before = area.st.units.len();
    area.with_ctx(|ctx| ctx.dispatch_sorc_events(9, 0, skill_sor::Other::Unit(z_uniq), None));
    area.st.units[z_uniq as usize].mode = mode::DEAD;
    area.with_ctx(|ctx| ctx.dispatch_sorc_events(0xD, z_uniq, skill_sor::Other::None, None));
    assert_eq!(area.st.units.len(), units_before, "Rest-In-Peace corpse does not reanimate");

    // Clear Rest in Peace on the hero so the next corpse can revive.
    area.st.units[0].item_stats.remove(&(STAT_ITEM_RESTINPEACE << 16));
    if let Some(v) = area.st.combat.sorc.unit_events.get_mut(&0) {
        v.retain(|e| e.func != 29);
    }
    area.with_ctx(|ctx| ctx.set_state(z_unint, STATE_UNINTERRUPTABLE, false));
    area.with_ctx(|ctx| ctx.dispatch_sorc_events(9, 0, skill_sor::Other::Unit(z_unint), None));
    area.st.units[z_unint as usize].mode = mode::DEAD;
    area.with_ctx(|ctx| ctx.dispatch_sorc_events(0xD, z_unint, skill_sor::Other::None, None));
    assert_eq!(area.st.units.len(), units_before + 1, "Reanimate spawned revived monster on event 0xD");
    let revived = units_before as UnitId;
    assert!(area.st.units[revived as usize].states.get(crate::monster::live::combat::summon::STATE_REVIVE), "revived has STATE_revive");
    assert!(area.st.units[z_unint as usize].states.get(item_events::STATE_CORPSEEXP), "corpse marked STATE_corpseexp");

    assert!(area.st.events.iter().all(|e| !matches!(e, Event::Unported { .. })), "zero unported across all ITEMEVENTs: {:?}", area.st.events);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn item_casts_keep_the_first_room_link_for_each_caster() {
    for first in [0, 1] {
        let mut game = Game { clients: vec![placed_archer()], ..Default::default() };
        let mut area = area_with_zombie();
        area.st.combat.rules = Some(shared().rules.clone());
        area.st.init_mark = area.st.units.len();
        area.clear_update_data();
        let param = ((NOVA as u16) << 6) | 2;
        for (unit, stat) in [(0, STAT_ITEM_SKILLONLEVELUP), (1, STAT_ITEM_SKILLONGETHIT)] {
            area.st.units[unit].item_stats.insert((stat << 16) | u32::from(param), 100);
            item_events::register_stat_item_event(&mut area.st, unit as UnitId, stat, param);
        }

        // The second caster goes to the head. Another cast by the first stays on its original link.
        area.with_game_ctx(Some(&mut game), |ctx| {
            for caster in [first, 1 - first, first] {
                if caster == 0 {
                    ctx.dispatch_sorc_events(12, 0, skill_sor::Other::None, None);
                } else {
                    let mut hit = Damage { result_flags: 4, ..Damage::default() };
                    ctx.dispatch_sorc_events(1, 1, skill_sor::Other::Unit(0), Some(&mut hit));
                }
            }
        });
        let earlier = area.st.units[first].update_link;
        assert!(earlier != 0 && earlier < area.st.units[1 - first].update_link);
        area.link_dirty_units(&mut game);
        area.send_unit_updates(&mut game, 0, (0, 0), &mut |_, _, _, _| Vec::new());
        let packets = split_packets(&game.clients[0].queue.chain().concat());
        let casts: Vec<_> = packets.iter().map(|p| p[0]).filter(|&op| matches!(op, 0x99 | 0x9A)).collect();
        let op = [0x9A, 0x99];
        assert_eq!(casts, [op[1 - first], op[first], op[first]]);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn item_casts_resolve_the_dying_or_freed_target_at_room_update() {
    use d2_gs::skill_casts::CastPacket;

    for freed in [false, true] {
        let mut observer = observer_client(0xFFFF).client;
        observer.room = Some(2);
        observer.adjacent_rooms = vec![1, 2];
        let mut distant = observer_client(0xFFFF).client;
        distant.guid = 3;
        distant.client_no = 3;
        distant.room = Some(3);
        let mut game = Game { clients: vec![placed_archer(), observer, distant], ..Default::default() };
        let players = [archer_spec(), observer_spec(), PlayerSpec { client: 2, ..observer_spec() }];
        let spawn = SpawnSpec { guid: ZOMBIE_GUID, x: 102, y: 100, seed: (1, 2), room: 1, class: None, creation_level: None };
        let mut area = Area::new(monster_rules(1, [8; 3]), &game, &players, &[spawn]);
        area.st.combat.rules = Some(shared().rules.clone());
        area.st.init_mark = area.st.units.len();
        area.clear_update_data();

        // The killing blow triggers Fire Bolt on the victim, then Nova on level gain.
        let player = &mut area.st.units[0];
        player.set(stat::EXPERIENCE, shared().experience.line_level(0, 1) as i32 - 1);
        player.path.walk_target = [108, 103];
        for (stat, skill, level) in [(STAT_ITEM_SKILLONHIT, FIRE_BOLT, 3), (STAT_ITEM_SKILLONLEVELUP, NOVA, 2)] {
            player.item_stats.insert((stat << 16) | ((skill as u32) << 6) | level, 100);
        }
        item_events::sync_player_item_events(&mut area.st, 0);
        area.with_game_ctx(Some(&mut game), |ctx| {
            let mut hit = Damage { result_flags: 1, hit_flags: 0x20, dmg_total: 100 << 8, ..Damage::default() };
            ctx.apply_damage_to_unit(0, 3, &mut hit, false);
            ctx.get_hit_calculation(0, 3, &mut hit);
            assert!(ctx.u(3).dead());
            assert_eq!(ctx.u(0).stat(stat::LEVEL), 2);

            // Only the observer still sees the victim's room. The point cast keeps
            // its original aim even though both paths have changed by delivery.
            ctx.um(0).path.walk_target = [111, 102];
            ctx.um(3).room = Some(2);
            ctx.um(3).path.dynamic.as_mut().unwrap().set_sp1(113, 104);
            if freed {
                ctx.free_unit(3);
            }
        });

        let target = CastPacket::OnUnit {
            queued: true, unit_type: 0, unit_id: ARCHER_GUID, skill: FIRE_BOLT as u16, level: 3,
            target_type: 1, target_id: ZOMBIE_GUID, item_effect: 1,
        }.encode();
        let hidden = CastPacket::AtPoint {
            queued: true, unit_type: 0, unit_id: ARCHER_GUID, skill: FIRE_BOLT as u32, level: 3,
            x: 113, y: 104, item_effect: 1,
        }.encode();
        let point = CastPacket::AtPoint {
            queued: true, unit_type: 0, unit_id: ARCHER_GUID, skill: NOVA as u32, level: 2,
            x: 108, y: 103, item_effect: 0,
        }.encode();
        area.link_dirty_units(&mut game);
        for recipient in [0, 1, 2] {
            area.send_unit_updates(&mut game, recipient, (0, 0), &mut |_, _, _, _| Vec::new());
            let packets = split_packets(&game.clients[recipient].queue.chain().concat());
            let casts: Vec<_> = packets.iter().filter(|p| matches!(p[0], 0x99 | 0x9A)).collect();
            if recipient == 2 {
                assert!(casts.is_empty());
            } else {
                let first = if freed || recipient == 1 { &target } else { &hidden };
                assert_eq!(casts, [first, &point], "recipient {recipient}, freed {freed}");
            }
        }
    }
}

/// Check monster Inferno, bow attacks and Act II-V skill handlers.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn monster_inferno_bow_and_skills_vectors() {
    let c = summon_classes();
    let table = MonStatsTable::parse(&c.monstats, &c.monstats2).unwrap();
    let rules = &shared().rules;
    // Find a hostile monster class with a drawn bow (`align == 0 && BaseW == b"bow"`).
    let archer_class = (0..table.len() as i32)
        .find(|&id| {
            let r = installed_rules(id);
            r.class.align == 0 && r.class.base_weapon == *b"bow"
        })
        .expect("hostile monster class with BaseW == bow");
    let archer_rules = installed_rules(archer_class);
    let zombie_rules = installed_rules(0);
    let game = crate::egress::frame::Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() };
    let spawns = [
        SpawnSpec { guid: 0x30, x: 105, y: 100, seed: (11, 666), room: 1, class: Some(archer_class), creation_level: None },
        SpawnSpec { guid: 0x31, x: 103, y: 100, seed: (12, 666), room: 1, class: Some(0), creation_level: None },
    ];
    let mut area = Area::with_classes(
        zombie_rules.clone(),
        vec![archer_rules, zombie_rules],
        &game,
        &[archer_spec()],
        &spawns,
        Default::default(),
    );
    area.st.rules.states = super::sorc::installed_states().clone();
    area.st.combat.rules = Some(rules.clone());
    let mon_archer = area.st.units.iter().find(|u| u.guid == 0x30).unwrap().id;
    let mon_zombie = area.st.units.iter().find(|u| u.guid == 0x31).unwrap().id;
    // Direct effect calls need the same unit and path targets as a mode change.
    use super::mon_skill_tests::set_monster_target;
    set_monster_target(&mut area, mon_archer, Some(0));
    set_monster_target(&mut area, mon_zombie, Some(0));

    // A monster holding a bow can fire an arrow with the applicable modifier.
    assert!(area.with_ctx(|ctx| ctx.mon_st_attack(mon_archer, 1)), "monster bow ammo check passes");
    area.with_ctx(|ctx| ctx.mon_do_attack(mon_archer, 1));
    assert!(
        area.st.combat.events.iter().any(|e| matches!(e, MissileEvent::Launch { owner, missile: m, .. } if *owner == mon_archer && *m == missile::ARROW)),
        "monster bow fired MissileArrow"
    );
    area.st.units[mon_archer as usize].set(cstat::ITEM_MAGICARROW, 5);
    area.with_ctx(|ctx| ctx.mon_do_attack(mon_archer, 1));
    assert!(
        area.st.combat.events.iter().any(|e| matches!(e, MissileEvent::Launch { owner, missile: m, .. } if *owner == mon_archer && *m == missile::MAGIC_ARROW)),
        "monster bow with ITEM_MAGICARROW fired MissileMagicarrow"
    );
    area.st.units[mon_archer as usize].set(cstat::ITEM_MAGICARROW, 0);
    area.st.units[mon_archer as usize].set(cstat::ITEM_EXPLOSIVEARROW, 4);
    area.with_ctx(|ctx| ctx.mon_do_attack(mon_archer, 1));
    assert!(
        area.st.combat.events.iter().any(|e| matches!(e, MissileEvent::Launch { owner, missile: m, .. } if *owner == mon_archer && *m == missile::EXPLOSIVE_ARROW)),
        "monster bow with ITEM_EXPLOSIVEARROW fired MissileExplodingarrow"
    );

    // Check the attack accumulation flag (0x26) with Werewolf state 139.
    let acc_state = (0..0x100u32)
        .find(|&s| area.st.rules.states.flag(s, 0x26))
        .expect("installed state with flag 0x26");
    area.with_ctx(|ctx| ctx.set_state(mon_zombie, acc_state, true));
    assert!(area.with_ctx(|ctx| ctx.mon_st_attack(mon_zombie, 1)), "mon_st_attack with flag 0x26");
    area.with_ctx(|ctx| ctx.mon_do_attack(mon_zombie, 1));
    area.with_ctx(|ctx| ctx.set_state(mon_zombie, acc_state, false));

    // Monster Inferno sets frame 0xB00. Before Param1 it schedules a mode change two frames later,
    // otherwise the state expires.
    area.with_ctx(|ctx| ctx.set_state(mon_zombie, skill_sor::STATE_INFERNO, true));
    area.st.combat.sorc.cursor.insert(mon_zombie, (100, 100));
    area.st.combat.skill_params.insert(mon_zombie, [1, 0, 0]);
    area.st.frame = 0;
    area.with_ctx(|ctx| ctx.sorc_do_func(mon_zombie, INFERNO, 1, 19));
    assert_eq!(area.st.units[mon_zombie as usize].anim.gfx_frame, 0xB00, "monster Inferno sets gfx_frame 0xB00");
    assert!(area.st.units[mon_zombie as usize].states.get(skill_sor::STATE_INFERNO), "monster Inferno stays active at frame 0 < 1");
    area.st.frame = 5;
    area.with_ctx(|ctx| ctx.sorc_do_func(mon_zombie, INFERNO, 1, 19));
    assert!(!area.st.units[mon_zombie as usize].states.get(skill_sor::STATE_INFERNO), "monster Inferno expires when frame >= Param1");

    // Exercise healing, freezing melee, directional volleys, curses and tentacle skills from the
    // installed monster rows.
    let find_skill_do = |func: i32| -> i32 {
        rules.skills.iter().position(|r| r.srvdofunc == func).unwrap_or_else(|| panic!("no skill with srvdofunc {func}")) as i32
    };
    area.st.units[mon_zombie as usize].set(stat::MAXHP, 400 << 8);
    area.st.units[mon_zombie as usize].set(stat::HITPOINTS, 200 << 8);
    let s86 = find_skill_do(86);
    assert!(area.with_ctx(|ctx| ctx.mon_do(mon_zombie, s86, 5)), "do 86 SelfHeal");
    assert!(area.st.units[mon_zombie as usize].stat(stat::HITPOINTS) > 200 << 8, "do 86 healed caster");

    for func in [99, 100, 101, 105, 112, 130, 136, 139, 140] {
        let sk = find_skill_do(func);
        area.st.combat.current_skill.insert(mon_zombie, sk);
        assert!(area.with_ctx(|ctx| ctx.mon_do(mon_zombie, sk, 3)), "monster srvdofunc {func} (skill {sk}) failed");
    }
    // Function 110 uses the archer's explosive arrow modifier.
    let s110 = find_skill_do(110);
    area.st.combat.current_skill.insert(mon_archer, s110);
    let before = area.st.combat.events.len();
    assert!(area.with_ctx(|ctx| ctx.mon_do(mon_archer, s110, 3)), "monster srvdofunc 110 (skill {s110}) failed");
    assert!(area.st.combat.events[before..].iter().any(|e| matches!(e,
        MissileEvent::Launch { owner, missile: m, .. } if *owner == mon_archer && *m == missile::EXPLOSIVE_ARROW
    )), "effect 110 uses the active explosive arrow modifier");
    // Function 133 applies the death spawn state (110) to a hostile monster.
    let s133 = find_skill_do(133);
    set_monster_target(&mut area, mon_zombie, Some(mon_archer));
    area.st.combat.current_skill.insert(mon_zombie, s133);
    assert!(area.with_ctx(|ctx| ctx.mon_do(mon_zombie, s133, 3)), "monster srvdofunc 133 (skill {s133}) failed");
    assert!(area.st.units[mon_archer as usize].states.get(110), "do 133 set STATE_pregnant on monster target");

    let bad_unported: Vec<_> = area
        .st
        .events
        .iter()
        .filter(|e| matches!(e, Event::Unported { what, .. } if *what != "missile server do function outside the ported set"))
        .collect();
    assert!(bad_unported.is_empty(), "unexpected unported in monster inferno/bow/skills: {bad_unported:?}");
}

#[derive(Clone, Copy)]
enum TcpAction {
    Select { left: bool, skill: i32, owner: u32 },
    RightAt { opcode: u8, x: i32, y: i32, gap: u32 },
    RightUnit { opcode: u8, unit_type: u32, guid: u32, gap: u32 },
}

struct TcpRun {
    own: Vec<Vec<u8>>,
    observer: Vec<Vec<u8>>,
    report: EncounterReport,
}

fn serve_tcp_with_classes(
    config: EncounterHost,
    classes: Vec<Rules>,
    hero_script: Vec<u8>,
    setup: impl FnOnce(&mut Area) + Send + 'static,
) -> (Vec<u8>, Vec<u8>, EncounterReport) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || serve_level_encounter(&listener, &config, classes, Default::default(), setup));
    let read = |script: Vec<u8>| {
        let mut wire = TcpStream::connect(address).unwrap();
        wire.set_read_timeout(Some(Duration::from_secs(120))).unwrap();
        wire.write_all(&script).unwrap();
        thread::spawn(move || {
            let mut received = Vec::new();
            wire.read_to_end(&mut received).unwrap();
            received
        })
    };
    let hero = read(hero_script);
    let observer = read(logon(4, b"Observer"));
    let report = server.join().unwrap().unwrap();
    (hero.join().unwrap(), observer.join().unwrap(), report)
}

fn run_tcp(
    class: u8,
    levels: &[(i32, i32)],
    mana: i32,
    frames: u32,
    spawns: &[(u32, i32, i32, Rules)],
    loot: Option<LootConfig>,
    actions: &[TcpAction],
    setup: impl FnOnce(&mut Area) + Send + 'static,
) -> TcpRun {
    let mut config = encounter(0xFFFF, 0xFFFF, 0, 500, None);
    config.rules.states = super::sorc::installed_states().clone();
    super::pal_tests::apply_installed_zombie_flags(&mut config.rules.class);
    config.rules.class.flags2 |= 1 << 9;
    config.frames = frames;
    config.spawns = spawns
        .iter()
        .enumerate()
        .map(|(k, &(guid, x, y, ref r))| SpawnSpec { guid, x, y, seed: (0x50 + k as u32, 666), room: 1, class: Some(r.class.id), creation_level: None })
        .collect();
    let classes: Vec<Rules> = spawns.iter().map(|(_, _, _, r)| r.clone()).collect();
    config.loot = loot;
    let client = &mut config.clients[0].client;
    client.class = class;
    client.char_name = b"Hero".to_vec();
    let unit = client.unit.as_mut().unwrap();
    unit.mana = mana;
    unit.max_mana = mana;
    unit.hitpoints = 200000 << 8;
    unit.max_life = 200000 << 8;

    let mut script = logon(class, b"Hero");
    config.commands = Vec::new();
    let mut frame = 20;
    for &action in actions {
        match action {
            TcpAction::Select { left, skill: s, owner } => {
                config.commands.push((frame, Command::SelectSkill { client: 0 }));
                script.push(0x3C);
                script.extend((s as u16).to_le_bytes());
                script.extend((if left { 0x8000u16 } else { 0u16 }).to_le_bytes());
                script.extend(owner.to_le_bytes());
                frame += 3;
            }
            TcpAction::RightAt { opcode, x, y, gap } => {
                config.commands.push((frame, Command::RightSkillOnLocation { client: 0, opcode }));
                script.push(opcode);
                script.extend((x as u16).to_le_bytes());
                script.extend((y as u16).to_le_bytes());
                frame += gap;
            }
            TcpAction::RightUnit { opcode, unit_type, guid, gap } => {
                config.commands.push((frame, Command::RightSkillOnUnit { client: 0, opcode }));
                script.push(opcode);
                script.extend(unit_type.to_le_bytes());
                script.extend(guid.to_le_bytes());
                frame += gap;
            }
        }
    }
    let level_map: BTreeMap<i32, i32> = levels.iter().copied().collect();
    let class_i = i32::from(class);
    let (own, observer, report) = serve_tcp_with_classes(config, classes, script, move |area| {
        let i = shared();
        area.st.combat.rules = Some(i.rules.clone());
        area.st.combat.arms.insert(0, ctables::arms(&i.anim, class_i, None, None));
        area.st.combat.game_seed = crate::seed::streams::GameStream::new(Seed::from_words(0, 7));
        area.st.combat.skill_levels.insert(0, level_map);
        ms::init_spawned_skills(&mut area.st);
        setup(area);
    });
    TcpRun { own: packets(&own), observer: packets(&observer), report }
}

fn has_state_on(stream: &[Vec<u8>], unit_type: u8, guid: u32, state: u8) -> bool {
    stream.iter().any(|p| {
        p.len() >= 7
            && p[1] == unit_type
            && p[2..6] == guid.to_le_bytes()
            && ((p[0] == 0xA7 && p[6] == state) || (p[0] == 0xA8 && p.len() > 7 && p[7] == state))
    })
}

/// Check five TCP encounters from an observer. Cover Fire Bolt synergy, conversion immunity, item
/// casts (0x99), point throws (0x3E) and monster bow, Inferno and curse actions.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn batched_tcp_encounters() {
    let mut fails = Vec::new();
    let rules = &shared().rules;
    let c = summon_classes();
    let table = MonStatsTable::parse(&c.monstats, &c.monstats2).unwrap();
    let zombie = installed_rules(0);
    let andariel = installed_rules(156);

    // ---- Case A: Synergized missile cast (Fire Bolt with Fire Ball & Meteor synergies) ----
    let mut tough_z = zombie.clone();
    tough_z.class.min_hp = [4000; 3];
    tough_z.class.max_hp = [4000; 3];
    let run_syn = run_tcp(
        1,
        &[(FIRE_BOLT, 5), (47, 10), (56, 10)],
        300 << 8,
        120,
        &[(0x10, 106, 100, tough_z.clone())],
        None,
        &[
            TcpAction::Select { left: false, skill: FIRE_BOLT, owner: OWN },
            TcpAction::RightAt { opcode: 0x0C, x: 106, y: 100, gap: 25 },
        ],
        |area| {
            if let Some(z) = area.st.units.iter_mut().find(|u| u.guid == 0x10) {
                z.ai = None;
            }
        },
    );
    let syn_launches = run_syn.report.missiles.iter().filter(|e| matches!(e, MissileEvent::Launch { owner: 0, .. })).count();
    let syn_hits = run_syn.report.events.iter().filter(|e| matches!(e, Event::Hit { attacker: 0, .. })).count();
    let syn_unported: Vec<&str> = run_syn.report.events.iter().filter_map(|e| if let Event::Unported { what, .. } = e { Some(*what) } else { None }).collect();
    if syn_launches == 0 || syn_hits == 0 || !syn_unported.is_empty() {
        fails.push(format!("Case A synergized missile: launches={syn_launches} hits={syn_hits} unported={syn_unported:?}"));
    }

    // Mind Blast changes eligible targets to AI state 0xB.
    let run_mb = run_tcp(
        6,
        &[(MIND_BLAST, 20)],
        500 << 8,
        180,
        &[(0x20, 103, 100, tough_z.clone()), (0x21, 104, 100, andariel)],
        None,
        &[
            TcpAction::Select { left: false, skill: MIND_BLAST, owner: OWN },
            TcpAction::RightAt { opcode: 0x0C, x: 103, y: 100, gap: 25 },
            TcpAction::RightAt { opcode: 0x0C, x: 103, y: 100, gap: 25 },
            TcpAction::RightAt { opcode: 0x0C, x: 103, y: 100, gap: 25 },
            TcpAction::RightAt { opcode: 0x0C, x: 103, y: 100, gap: 25 },
        ],
        |area| {
            for guid in [0x20, 0x21] {
                if let Some(u) = area.st.units.iter_mut().find(|u| u.guid == guid) {
                    u.ai = None;
                }
            }
        },
    );
    let mb_z_conv = has_state_on(&run_mb.observer, 1, 0x20, STATE_CONVERSION as u8);
    let mb_boss_conv = has_state_on(&run_mb.observer, 1, 0x21, STATE_CONVERSION as u8);
    let mb_unported: Vec<&str> = run_mb.report.events.iter().filter_map(|e| if let Event::Unported { what, .. } = e { Some(*what) } else { None }).collect();
    if !mb_z_conv || mb_boss_conv || !mb_unported.is_empty() {
        fails.push(format!("Case B Mind Blast TCP: z_conv={mb_z_conv} boss_conv={mb_boss_conv} unported={mb_unported:?}"));
    }

    // ---- Case C: CtC on Striking (func 20) & When Struck (func 21) item procs over TCP ----
    let ctc_hit_param = ((FROST_NOVA as u16) << 6) | 3;
    let ctc_gethit_param = ((NOVA as u16) << 6) | 2;
    // Allow time for the zombie to return to idle after each hit and wait for its next scheduled
    // decision before striking.
    let run_ctc = run_tcp(
        4,
        &[],
        300 << 8,
        360,
        &[(0x30, 102, 100, tough_z.clone())],
        Some(LootConfig { data: loot_data(), forced_seed: LOOT_SEED, ground: Vec::new(), carried: Vec::new() }),
        &[
            TcpAction::Select { left: false, skill: 0, owner: OWN },
            TcpAction::RightUnit { opcode: 0x0D, unit_type: 1, guid: 0x30, gap: 25 },
            TcpAction::RightUnit { opcode: 0x0D, unit_type: 1, guid: 0x30, gap: 25 },
        ],
        move |area| {
            area.st.units[0].set(stat::TOHIT, 5000);
            area.st.units[0].set(stat::LEVEL, 30);
            let _sword = carry(area.st.loot.as_mut().unwrap(), b"ssd ", |i| {
                equipped(4)(i);
                let mut m = ModList { flags: 0x40, ..Default::default() };
                m.set(STAT_ITEM_SKILLONHIT, u32::from(ctc_hit_param), 100);
                m.set(STAT_ITEM_SKILLONGETHIT, u32::from(ctc_gethit_param), 100);
                i.mods.push(m);
            });
            let g = crate::egress::frame::Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() };
            crate::item::stats::sync_players(&mut area.st, &g);
            item_events::sync_player_item_events(&mut area.st, 0);
            // Boost monster AR so it also strikes hero to trigger CtC When Struck!
            if let Some(z) = area.st.units.iter_mut().find(|u| u.guid == 0x30) {
                z.set(stat::TOHIT, 5000);
            }
        },
    );
    let ctc_99_fnova = run_ctc.observer.iter().any(|p| p.len() == 16 && p[0] == 0x99 && p[6..8] == (FROST_NOVA as u16).to_le_bytes());
    let ctc_99_nova = run_ctc.observer.iter().any(|p| p.len() == 16 && p[0] == 0x99 && p[6..8] == (NOVA as u16).to_le_bytes());
    let ctc_unported: Vec<&str> = run_ctc.report.events.iter().filter_map(|e| if let Event::Unported { what, .. } = e { Some(*what) } else { None }).collect();
    if !ctc_99_fnova || !ctc_99_nova || !ctc_unported.is_empty() {
        fails.push(format!("Case C CtC TCP: 0x99_fnova={ctc_99_fnova} 0x99_nova={ctc_99_nova} unported={ctc_unported:?}"));
    }

    // Throw at a point.
    let run_throw = run_tcp(
        0,
        &[],
        100 << 8,
        120,
        &[(0x40, 108, 100, tough_z.clone())],
        Some(LootConfig { data: loot_data(), forced_seed: LOOT_SEED, ground: Vec::new(), carried: Vec::new() }),
        &[
            TcpAction::Select { left: false, skill: skill::THROW, owner: OWN },
            TcpAction::RightAt { opcode: 0x0C, x: 108, y: 100, gap: 30 },
        ],
        |area| {
            let jav_guid = carry(area.st.loot.as_mut().unwrap(), b"jav ", |i| {
                equipped(4)(i);
                i.set(cstat::QUANTITY, 10);
            });
            let g = crate::egress::frame::Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() };
            crate::item::stats::sync_players(&mut area.st, &g);
            let i = shared();
            let cid = area.st.loot.as_mut().unwrap().inventory(0).items.last().unwrap().class_id;
            let profile = crate::monster::live::combat::WeaponProfile::from_tables(&i.tables, cid).unwrap();
            let mut stats = BTreeMap::new();
            stats.insert(cstat::QUANTITY, 10);
            let eq = crate::monster::live::combat::Equipped { guid: jav_guid, profile, stats, quality: 2, broken: false, disabled: false };
            area.st.combat.arms.insert(0, ctables::arms(&i.anim, 0, Some(eq), None));
            if let Some(z) = area.st.units.iter_mut().find(|u| u.guid == 0x40) {
                z.ai = None;
            }
        },
    );
    let throw_modes = run_throw.report.events.iter().filter(|e| matches!(e, Event::Mode { unit: 0, mode, .. } if *mode == pmode::THROW)).count();
    let throw_launches = run_throw.report.missiles.iter().filter(|e| matches!(e, MissileEvent::Launch { owner: 0, quantity: 9, .. })).count();
    let throw_0x3e = run_throw.own.iter().any(|p| p.first() == Some(&0x3E));
    let throw_unported: Vec<&str> = run_throw.report.events.iter().filter_map(|e| if let Event::Unported { what, .. } = e { Some(*what) } else { None }).collect();
    if throw_modes == 0 || throw_launches == 0 || !throw_0x3e || !throw_unported.is_empty() {
        fails.push(format!("Case D Throw XY TCP: modes={throw_modes} launches={throw_launches} 0x3E={throw_0x3e} unported={throw_unported:?}"));
    }

    // Monster bow attacks, Inferno and an Oblivion Knight's random curse over TCP.
    let archer_class = (0..table.len() as i32)
        .find(|&id| installed_rules(id).class.base_weapon == *b"bow")
        .expect("bow monster class");
    let ok_class = (0..table.len() as i32)
        .find(|&id| table.ai(id).is_some_and(|r| r.skills.iter().any(|&s| s >= 0 && rules.skills.get(s as usize).is_some_and(|sk| sk.srvdofunc == 112))))
        .expect("Oblivion Knight class with do 112 RandomCurse");
    let ok_curse_skill = table.ai(ok_class).unwrap().skills.iter().copied().find(|&s| s >= 0 && rules.skills[s as usize].srvdofunc == 112).unwrap() as i32;
    let run_mon = run_tcp(
        4,
        &[],
        200 << 8,
        120,
        &[(0x50, 106, 100, installed_rules(archer_class)), (0x51, 104, 102, installed_rules(ok_class))],
        None,
        &[],
        move |area| {
            let archer = area.st.units.iter().find(|u| u.guid == 0x50).unwrap().id;
            let ok = area.st.units.iter().find(|u| u.guid == 0x51).unwrap().id;
            area.st.units[archer as usize].target = Some(0);
            area.st.units[ok as usize].target = Some(0);
            assert!(area.with_ctx(|ctx| ctx.mon_st_attack(archer, 1)));
            area.with_ctx(|ctx| ctx.mon_do_attack(archer, 1));
            assert!(area.with_ctx(|ctx| ctx.mon_do(ok, ok_curse_skill, 5)));
            // Also trigger monster Inferno tick cleanly.
            area.with_ctx(|ctx| ctx.set_state(ok, skill_sor::STATE_INFERNO, true));
            area.st.combat.skill_params.insert(ok, [1, 0, 0]);
            area.with_ctx(|ctx| ctx.sorc_do_func(ok, INFERNO, 1, 19));
        },
    );
    let mon_arrows = run_mon.report.missiles.iter().filter(|e| matches!(e, MissileEvent::Launch { owner, missile: m, .. } if *owner != 0 && *m == missile::ARROW)).count();
    let hero_cursed = [9u8, 19, 55, 58, 60, 61].iter().any(|&s| has_state_on(&run_mon.observer, 0, ARCHER_GUID, s));
    let mon_unported: Vec<&str> = run_mon
        .report
        .events
        .iter()
        .filter_map(|e| if let Event::Unported { what, .. } = e { Some(*what) } else { None })
        .filter(|w| w.contains("ShootArrow") || w.contains("CheckThrowableAmmo") || w.contains("InfernoCastInfernoTick") || w.contains("monster skill do function"))
        .collect();
    if mon_arrows == 0 || !hero_cursed || !mon_unported.is_empty() {
        fails.push(format!("Case E monster bow/curse/inferno TCP: arrows={mon_arrows} hero_cursed={hero_cursed} unported={mon_unported:?}"));
    }

    assert!(fails.is_empty(), "{}", fails.join("\n\n"));
}

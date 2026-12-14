//! Tests for monster AI changes, pet limits, combat reach, resurrection, form movement and cast
//! packets.

use std::collections::{BTreeMap, BTreeSet};

use super::inventory_moves::{LOOT_SEED, carry, equipped, loot_area, loot_data, move_packet, run as run_item_move};
use super::mon_skill_tests::installed_rules;
use super::summon_tests::{class_area, install_monstats, summon_classes, wire_positions};
use super::*;
use crate::item::generate::Item;
use crate::item::ground::Loot;
use crate::item::pickup::Status;
use crate::item::skill_select::{Hand, OWN};
use crate::item::stack::update_item_stats;
use crate::monster::encounter::{Command, EncounterReport, LootConfig, serve_level_encounter};
use crate::monster::hit::HitHost;
use crate::monster::live::combat::{mon_skill as ms, pmode, skill_druid, skill_sor, summon::montype};
use crate::monster::live::{Event, MonsterTraits, SpawnSpec};
use crate::monster::monstats::MonStatsTable;
use crate::monster::tables::MonClassTable;
use crate::path::{DynamicPath, PathEnv};
use crate::quest::{Quests, UnitRef};

const STAT_ITEM_CHARGED_SKILL: u32 = 204;
const STAT_ITEM_ALLSKILLS: u32 = 127;
const STATE_UNINTERRUPTABLE: u32 = 54;
const STATE_ATTACHED: u32 = 143;
const STATE_COLD: u32 = 11;

const FIRE_BOLT: i32 = 36;
const CHILLING_ARMOR: i32 = 60;
const RAISE_SKELETON: i32 = 70;
const SACRIFICE: i32 = 96;
const MIGHT: i32 = 98;
const ZEAL: i32 = 106;
const FANATICISM: i32 = 122;
const CONVERSION: i32 = 116;
const RAVEN: i32 = 221;
const WEREWOLF: i32 = 223;
const WEREBEAR: i32 = 228;
const CLOAK_OF_SHADOWS: i32 = 264;

const CHARGE_LAYER_FIREBOLT: u32 = ((FIRE_BOLT as u32) << 6) | 3;

fn add_charged_mod(item: &mut Item, skill_id: i32, level: u32, charges: u32, max: u32) {
    let layer = ((skill_id as u32) << 6) | (level & 0x3F);
    let value = ((max << 8) | (charges & 0xFF)) as i32;
    let mut list = crate::item::affix::ModList { flags: 0x40, ..Default::default() };
    list.set(STAT_ITEM_CHARGED_SKILL, layer, value);
    item.mods.push(list);
}

fn equip_charged_wand(area: &mut Area, class: i32, skill_id: i32, level: u32, charges: u32, max: u32, all_skills: i32) -> u32 {
    let wand = carry(area.st.loot.as_mut().unwrap(), b"wnd ", |i| {
        equipped(4)(i);
        add_charged_mod(i, skill_id, level, charges, max);
        if all_skills != 0 {
            i.set(STAT_ITEM_ALLSKILLS, all_skills);
        }
    });
    let game = crate::egress::frame::Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() };
    crate::item::stats::sync_players(&mut area.st, &game);
    let i = shared();
    let w = crate::monster::live::combat::WeaponProfile::from_tables(&i.tables, area.st.loot.as_mut().unwrap().inventory(0).items.last().unwrap().class_id);
    let eq = w.map(|p| crate::monster::live::combat::Equipped { guid: wand, profile: p, ..Default::default() });
    area.st.combat.arms.insert(0, ctables::arms(&i.anim, class, eq, None));
    wand
}

fn monstats_table() -> MonStatsTable {
    let c = summon_classes();
    MonStatsTable::parse(&c.monstats, &c.monstats2).unwrap()
}

/// Check class eligibility against every installed monster row, then exercise Cloak of Shadows on
/// individual units.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn cloak_can_switch_ai_class_table_and_guards() {
    let c = summon_classes();
    let table = MonClassTable::parse(&c.monstats, &c.monstats2, &shared().anim).unwrap();
    let (_, mon_rows) = crate::preset_resources::table_records(&c.monstats, "monstats.bin", 0x1A8).unwrap();
    let (_, ms2_rows) = crate::preset_resources::table_records(&c.monstats2, "monstats2.bin", 0x134).unwrap();
    let mut true_count = 0usize;
    let mut false_count = 0usize;
    for (id, mon) in mon_rows.chunks_exact(0x1A8).enumerate() {
        let m2_idx = i16::from_le_bytes([mon[0x18], mon[0x19]]);
        let mdt2 = usize::try_from(m2_idx)
            .ok()
            .and_then(|idx| ms2_rows.chunks_exact(0x134).nth(idx))
            .is_some_and(|r| r[0xF0] & 4 != 0);
        // Monster flags start at 0x0C. Byte 0 bit 6 marks bosses and byte 2 bit 0 permits AI
        // changes.
        let boss = mon[0x0C] & 0x40 != 0;
        let switchai = mon[0x0E] & 0x01 != 0;
        let expected = mdt2 && !boss && switchai;
        let class = table.class(id as i32).expect("class row");
        assert_eq!(class.can_switch_ai(), expected, "MonStats row {id}");
        if expected {
            true_count += 1;
        } else {
            false_count += 1;
        }
    }
    assert!(true_count > 100 && false_count > 50, "expected mix of switchable/non-switchable rows: {true_count}/{false_count}");
    assert!(table.class(0).unwrap().can_switch_ai(), "zombie1 (0) can switch AI");
    assert!(!table.class(156).unwrap().can_switch_ai(), "Andariel (156, boss) cannot switch AI");

    // Live area guard checks and Cloak of Shadows AI switch + curse expiry restore.
    let zombie_rules = installed_rules(0);
    let andariel_rules = installed_rules(156);
    let imp_class = (0..(mon_rows.len() / 0x1A8) as i32)
        .find(|&id| table.class(id).is_some_and(|r| r.base_id == 0x1EC && r.can_switch_ai()))
        .expect("switchable Imp row (base_id 0x1EC)");
    let imp_rules = installed_rules(imp_class);
    let game = crate::egress::frame::Game { clients: vec![placed_archer()], ..Default::default() };
    let spawns = [
        SpawnSpec { guid: 0x20, x: 103, y: 100, seed: (1, 666), room: 1, class: Some(0), creation_level: None },
        SpawnSpec { guid: 0x21, x: 104, y: 100, seed: (2, 666), room: 1, class: Some(156), creation_level: None },
        SpawnSpec { guid: 0x22, x: 105, y: 100, seed: (3, 666), room: 1, class: Some(imp_class), creation_level: None },
        SpawnSpec { guid: 0x23, x: 106, y: 100, seed: (4, 666), room: 1, class: Some(0), creation_level: None },
        // Just as close as the first zombie, but outside the caster's linked rooms.
        SpawnSpec { guid: 0x24, x: 97, y: 100, seed: (1, 666), room: 2, class: Some(0), creation_level: None },
    ];
    let mut area = Area::with_classes(
        zombie_rules.clone(),
        vec![zombie_rules, andariel_rules, imp_rules],
        &game,
        &[archer_spec()],
        &spawns,
        Default::default(),
    );
    area.st.rules.states = super::sorc::installed_states().clone();
    area.st.combat.rules = Some(shared().rules.clone());
    area.st.units[0].class = 6;
    area.st.units[0].class_id = 6;
    area.st.combat.skill_levels.insert(0, [(CLOAK_OF_SHADOWS, 1)].into());

    let z_ok = area.st.units.iter().find(|u| u.guid == 0x20).unwrap().id;
    let boss = area.st.units.iter().find(|u| u.guid == 0x21).unwrap().id;
    let imp = area.st.units.iter().find(|u| u.guid == 0x22).unwrap().id;
    let z_guard = area.st.units.iter().find(|u| u.guid == 0x23).unwrap().id;
    let z_unlinked = area.st.units.iter().find(|u| u.guid == 0x24).unwrap().id;

    assert!(area.with_ctx(|ctx| ctx.can_switch_ai(z_ok, 10)), "zombie1 passes SkillsCanSwitchAi(10)");
    assert!(area.with_ctx(|ctx| ctx.can_switch_ai(z_unlinked, 10)));
    assert!(!area.with_ctx(|ctx| ctx.can_switch_ai(z_ok, 0x14)), "special > 0x13 refused");
    assert!(!area.with_ctx(|ctx| ctx.can_switch_ai(boss, 10)), "boss class refused");

    // An attached Imp resists AI changes. Detaching it restores eligibility.
    assert!(area.with_ctx(|ctx| ctx.can_switch_ai(imp, 10)), "unattached Imp allowed");
    area.with_ctx(|ctx| ctx.set_state(imp, STATE_ATTACHED, true));
    assert!(!area.with_ctx(|ctx| ctx.can_switch_ai(imp, 10)), "attached Imp refused");
    area.with_ctx(|ctx| ctx.set_state(imp, STATE_ATTACHED, false));

    // Unique / SuperUnique / Uninterruptable refused.
    area.with_ctx(|ctx| ctx.set_monster_data_flags(z_guard, montype::UNIQUE, true));
    assert!(!area.with_ctx(|ctx| ctx.can_switch_ai(z_guard, 10)), "UNIQUE refused");
    area.with_ctx(|ctx| ctx.set_monster_data_flags(z_guard, montype::UNIQUE, false));
    area.with_ctx(|ctx| ctx.set_monster_data_flags(z_guard, montype::SUPERUNIQUE, true));
    assert!(!area.with_ctx(|ctx| ctx.can_switch_ai(z_guard, 10)), "SUPERUNIQUE refused");
    area.with_ctx(|ctx| ctx.set_monster_data_flags(z_guard, montype::SUPERUNIQUE, false));
    area.with_ctx(|ctx| ctx.set_state(z_guard, STATE_UNINTERRUPTABLE, true));
    assert!(!area.with_ctx(|ctx| ctx.can_switch_ai(z_guard, 10)), "STATE_uninterruptable refused");

    // Cloak of Shadows selects AI 10 for the eligible monster. Bosses and protected monsters keep
    // their normal AI.
    area.with_ctx(|ctx| ctx.ass_do(0, CLOAK_OF_SHADOWS, 1));
    assert!(area.st.units[0].states.get(153), "caster has STATE_cloak");
    assert!(area.st.units[z_ok as usize].states.get(156), "zombie1 has STATE_cloaked");
    let unlinked = &area.st.units[z_unlinked as usize];
    assert!(!unlinked.states.get(156), "Cloak skipped the unlinked room");
    assert_eq!(unlinked.ai.as_ref().unwrap().ai.function_id, 0, "unlinked zombie AI unchanged");
    let z_ai = area.st.units[z_ok as usize].ai.as_ref().unwrap();
    assert_eq!(z_ai.ai.function_id, 10, "Cloak switched zombie1 AI to 10");
    assert_eq!(z_ai.ai.function, Some("ThinkSpecialDimVision"));
    assert_eq!(area.st.units[boss as usize].ai.as_ref().unwrap().ai.function_id, 0, "boss AI unchanged");
    assert_eq!(area.st.units[z_guard as usize].ai.as_ref().unwrap().ai.function_id, 0, "uninterruptable AI unchanged");

    // Curse expiry restores the skeleton's default AI.
    area.with_ctx(|ctx| ctx.nec_curse_expire(z_ok, 156));
    let z_ai = area.st.units[z_ok as usize].ai.as_ref().unwrap();
    assert!(!area.st.units[z_ok as usize].states.get(156), "STATE_cloaked cleared");
    assert_eq!(z_ai.ai.function_id, 0, "Curse expiry restored function_id 0");
    assert_eq!(z_ai.ai.function, Some("ThinkSkeleton"));
}

/// Converting a minion detaches it from the pack. Releasing a leader clears all its minions.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn free_monster_minions_on_spawned_pack() {
    let zombie = installed_rules(0);
    let game = crate::egress::frame::Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() };
    let spawns = [
        SpawnSpec { guid: 0x100, x: 102, y: 100, seed: (1, 666), room: 1, class: Some(0), creation_level: None },
        SpawnSpec { guid: 0x101, x: 101, y: 100, seed: (2, 666), room: 1, class: Some(0), creation_level: None },
        SpawnSpec { guid: 0x102, x: 103, y: 101, seed: (3, 666), room: 1, class: Some(0), creation_level: None },
        SpawnSpec { guid: 0x103, x: 103, y: 99, seed: (4, 666), room: 1, class: Some(0), creation_level: None },
    ];
    let mut area = Area::with_classes(zombie.clone(), vec![zombie], &game, &[archer_spec()], &spawns, Default::default());
    area.st.rules.states = super::sorc::installed_states().clone();
    area.st.combat.rules = Some(shared().rules.clone());
    area.st.units[0].class = 3; // Paladin
    area.st.units[0].class_id = 3;
    area.st.units[0].set(stat::LEVEL, 30);
    area.st.combat.skill_levels.insert(0, [(CONVERSION, 20)].into());

    // Wire the pack via apply_monster_traits (same traits room_population produces).
    let traits = [
        MonsterTraits { guid: 0x100, monster_type: montype::UNIQUE, owner: Some((0x100, false, true)), ..Default::default() },
        MonsterTraits { guid: 0x101, monster_type: montype::MINION, owner: Some((0x100, true, false)), listed_by: Some(0x100), ..Default::default() },
        MonsterTraits { guid: 0x102, monster_type: montype::MINION, owner: Some((0x100, true, false)), listed_by: Some(0x100), ..Default::default() },
        MonsterTraits { guid: 0x103, monster_type: montype::MINION, owner: Some((0x100, true, false)), listed_by: Some(0x100), ..Default::default() },
    ];
    area.apply_monster_traits(&traits);

    let leader = area.st.units.iter().find(|u| u.guid == 0x100).unwrap().id;
    let m1 = area.st.units.iter().find(|u| u.guid == 0x101).unwrap().id;
    let m2 = area.st.units.iter().find(|u| u.guid == 0x102).unwrap().id;
    let m3 = area.st.units.iter().find(|u| u.guid == 0x103).unwrap().id;
    assert_eq!(area.st.combat.summon.minions.get(&leader).map(|v| v.as_slice()), Some(&[0x103, 0x102, 0x101][..]));

    // Retry the seeded conversion roll until the first minion converts.
    area.st.units[0].target = Some(m1);
    let conv_state = shared().rules.skills[CONVERSION as usize].auratargetstate as u32;
    let mut converted = false;
    for _ in 0..20 {
        area.with_ctx(|ctx| {
            let dmg = crate::monster::damage::Damage { result_flags: 1, ..Default::default() };
            ctx.um(0).combat_queue.push(crate::monster::live::CombatEntry { target: m1, damage: dmg.clone() });
            ctx.pal_do(0, CONVERSION, 20);
        });
        if area.st.units[m1 as usize].states.get(conv_state) {
            converted = true;
            break;
        }
    }
    assert!(converted, "Conversion should convert minion m1");
    assert_eq!(area.st.units[m1 as usize].ai.as_ref().unwrap().ai.owner_ex_guid, u32::MAX, "m1 owner cleared");
    assert_eq!(area.st.combat.summon.minions.get(&leader).map(|v| v.as_slice()), Some(&[0x103, 0x102][..]), "m1 removed from leader list");
    assert_eq!(area.st.units[m2 as usize].ai.as_ref().unwrap().ai.owner_ex_guid, 0x100, "m2 still owned by leader");
    assert_eq!(area.st.units[m3 as usize].ai.as_ref().unwrap().ai.owner_ex_guid, 0x100, "m3 still owned by leader");

    // Releasing the leader clears the remaining list.
    area.with_ctx(|ctx| ctx.free_monster_minions(leader));
    assert!(area.st.combat.summon.minions.get(&leader).is_none_or(|v| v.is_empty()), "leader minion list emptied");
    assert_eq!(area.st.units[m2 as usize].ai.as_ref().unwrap().ai.owner_ex_guid, u32::MAX, "m2 owner cleared");
    assert_eq!(area.st.units[m3 as usize].ai.as_ref().unwrap().ai.owner_ex_guid, u32::MAX, "m3 owner cleared");
}

/// Spending the final Raven charge or swapping out its wand removes both ravens.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn update_pet_max_on_item_skill_removal() {
    let rules = &shared().rules;
    let raven_pet_type = rules.skills[RAVEN as usize].pettype as usize;

    // Case A: charge depletion trims summon-charge pets.
    let (mut area, _) = loot_area(&[]);
    area.st.rules.states = super::sorc::installed_states().clone();
    area.st.combat.rules = Some(shared().rules.clone());
    area.st.classes.extend(summon_classes().rules.iter().cloned());
    area.st.units[0].class = 5;
    area.st.units[0].class_id = 5;
    area.st.units[0].room = Some(1);
    area.st.units[0].set(stat::LEVEL, 30);
    install_monstats(&mut area);
    let wand = equip_charged_wand(&mut area, 5, RAVEN, 5, 2, 5, 0);
    area.st.loot.as_mut().unwrap().inventory(0).hands.right = Hand { skill: RAVEN, owner: wand };
    area.st.combat.right_skill.insert(0, RAVEN);
    area.st.combat.current_skill.insert(0, RAVEN);
    area.st.combat.current_owner.insert(0, (RAVEN, wand));
    // Summon 2 Ravens using the charged skill (level 5 -> cap 5).
    for _ in 0..2 {
        area.with_ctx(|ctx| {
            ctx.st.combat.sorc.cursor.insert(0, (103, 100));
            ctx.druid_do(0, RAVEN, 5);
        });
    }
    let count_a = area.st.combat.summon.pets.get(&0).and_then(|l| l.get(raven_pet_type)).map_or(0, |l| l.pets.len());
    assert_eq!(count_a, 2, "2 Ravens summoned from charges");
    // Spend charge 2 -> 1 (still has charges: Ravens stay).
    area.with_ctx(|ctx| ctx.use_charged_skill_charge(0, RAVEN, wand));
    let count_mid = area.st.combat.summon.pets.get(&0).and_then(|l| l.get(raven_pet_type)).map_or(0, |l| l.pets.len());
    assert_eq!(count_mid, 2, "Ravens stay while 1 charge remains");
    // Spend last charge 1 -> 0: remove_item_skill -> update_pet_max -> cap 0, all Ravens trimmed!
    area.with_ctx(|ctx| ctx.use_charged_skill_charge(0, RAVEN, wand));
    let list_after = &area.st.combat.summon.pets[&0][raven_pet_type];
    assert_eq!(list_after.max, 0, "cap dropped to 0 after last charge spent");
    assert!(list_after.pets.is_empty(), "all charge-summoned Ravens trimmed, got {:?}", list_after.pets);

    // Case B: weapon swap 0x60 off a charged summon wand trims the charge-summoned Ravens.
    let (mut area, _) = loot_area(&[]);
    area.st.rules.states = super::sorc::installed_states().clone();
    area.st.combat.rules = Some(shared().rules.clone());
    area.st.classes.extend(summon_classes().rules.iter().cloned());
    area.st.units[0].class = 5;
    area.st.units[0].class_id = 5;
    area.st.units[0].room = Some(1);
    area.st.units[0].set(stat::LEVEL, 30);
    install_monstats(&mut area);
    let wand = equip_charged_wand(&mut area, 5, RAVEN, 5, 3, 5, 0);
    area.st.loot.as_mut().unwrap().inventory(0).hands.right = Hand { skill: RAVEN, owner: wand };
    area.st.combat.right_skill.insert(0, RAVEN);
    for _ in 0..2 {
        area.with_ctx(|ctx| {
            ctx.st.combat.sorc.cursor.insert(0, (103, 100));
            ctx.druid_do(0, RAVEN, 5);
        });
    }
    assert_eq!(area.st.combat.summon.pets[&0][raven_pet_type].pets.len(), 2);
    assert_eq!(run_item_move(&mut area, vec![0x60]), Status::Ok);
    let list_swapped = &area.st.combat.summon.pets[&0][raven_pet_type];
    assert_eq!(list_swapped.max, 0, "weapon swap off charged wand drops cap to 0");
    assert!(list_swapped.pets.is_empty(), "weapon swap off charged wand trims Ravens");
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn weapon_swap_only_trims_skeletons_for_a_specific_skill_bonus() {
    let mut rules = shared().rules.clone();
    ctables::load_skilldesc(&mut rules, &read_installed(crate::item::skill_select::SKILLDESC_MEMBER)).unwrap();
    let page = rules.skills[RAISE_SKELETON as usize].skill_page;
    assert!((1..=3).contains(&page));
    let tab = 2 * 8 + page as u32 - 1;
    for (bonus, layer, expected_max) in [
        (cstat::ITEM_ALLSKILLS, 0, 4),
        (cstat::ADDCLASSSKILLS, 2, 4),
        (cstat::ITEM_ADDSKILL_TAB, tab, 4),
        (cstat::ITEM_SINGLESKILL, RAISE_SKELETON as u32, 3),
    ] {
        check_skeleton_swap(&rules, bonus, layer, expected_max);
    }
}

fn check_skeleton_swap(rules: &CombatRules, bonus: u32, layer: u32, expected_max: i32) {
    use d2_gs::d2gs_messages::ServerMessage;

    let skel_pet_type = rules.skills[RAISE_SKELETON as usize].pettype as usize;
    let (mut area, _) = loot_area(&[]);
    area.st.rules.states = super::sorc::installed_states().clone();
    area.st.combat.rules = Some(rules.clone());
    area.st.classes.extend(summon_classes().rules.iter().cloned());
    area.st.units[0].class = 2;
    area.st.units[0].class_id = 2;
    area.st.units[0].room = Some(1);
    area.st.units[0].set(stat::LEVEL, 30);
    area.st.units[0].set(stat::STRENGTH, 100);
    area.st.units[0].set(stat::DEXTERITY, 100);
    area.st.combat.skill_levels.insert(0, [(RAISE_SKELETON, 4)].into());
    install_monstats(&mut area);
    let loot = area.st.loot.as_mut().unwrap();
    carry(loot, b"wnd ", |i| {
        equipped(4)(i);
        let mut list = crate::item::affix::ModList { flags: 0x40, ..Default::default() };
        list.set(bonus, layer, 2);
        i.mods = vec![list];
    });
    carry(loot, b"wnd ", |i| {
        equipped(11)(i);
        i.mods.clear();
    });
    let mut game = crate::egress::frame::Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() };
    crate::item::stats::sync_players(&mut area.st, &game);
    let cap_with_wand = area.with_ctx(|ctx| {
        let lvl = crate::monster::live::combat::skill_level(ctx.st, ctx.u(0), RAISE_SKELETON);
        assert_eq!(lvl, 6, "Raise Skeleton with bonus stat {bonus}");
        ctx.skill_calc_value(0, rules.skills[RAISE_SKELETON as usize].petmax, RAISE_SKELETON, lvl)
    });
    assert_eq!(cap_with_wand, 4, "Raise Skeleton petmax at level 6");
    // Spawn 4 skeletons into the pet list at cap 4.
    let skel_class = rules.skills[RAISE_SKELETON as usize].summon;
    for k in 0..4 {
        area.with_ctx(|ctx| {
            let cast = crate::monster::live::combat::summon::PetCast {
                owner: 0,
                class: skel_class,
                mode: 1,
                flags: 1,
                at: (102 + k, 100),
                pet_type: skel_pet_type as i32,
                skill_calc: cap_with_wand,
                function_id: 0,
            };
            ctx.create_summon(cast);
        });
    }
    let summoned = area.st.combat.summon.pets[&0][skel_pet_type].pets.clone();
    assert_eq!(summoned.len(), 4);
    area.st.combat.direct.clear();
    assert_eq!(area.move_item(&mut game, 0, &move_packet(0x60, &[])), Some(Status::Ok));
    let owner = split_packets(&game.clients[0].queue.chain().concat());
    let mut messages = owner.iter().map(|packet| ServerMessage::decode(packet).unwrap());
    if bonus == cstat::ITEM_SINGLESKILL {
        // The list removal, kill handler and final notification all name the oldest pet.
        for _ in 0..3 {
            assert!(matches!(messages.next(), Some(ServerMessage::PetUpdate(p)) if p.add == 0 && p.pet_id == summoned[0]));
        }
    }
    assert!(matches!(messages.next(), Some(ServerMessage::WeaponSwitch(_))));
    for hand in [1, 0] {
        assert!(matches!(messages.next(), Some(ServerMessage::SetSkill(s)) if s.hand == hand));
    }
    assert!(messages.next().is_none());
    let cap_without_wand = area.with_ctx(|ctx| {
        let lvl = crate::monster::live::combat::skill_level(ctx.st, ctx.u(0), RAISE_SKELETON);
        assert_eq!(lvl, 4, "Raise Skeleton after losing stat {bonus}");
        ctx.skill_calc_value(0, rules.skills[RAISE_SKELETON as usize].petmax, RAISE_SKELETON, lvl)
    });
    assert_eq!(cap_without_wand, 3, "Raise Skeleton petmax at level 4");
    let skels = &area.st.combat.summon.pets[&0][skel_pet_type];
    assert_eq!(skels.max, expected_max, "stored limit after losing stat {bonus}");
    assert_eq!(skels.pets, summoned[4 - expected_max as usize..], "survivors after losing stat {bonus}");

    // A later full refresh applies the lower limit even after a broad bonus was lost.
    area.with_ctx(|ctx| ctx.update_passives_and_pets(0));
    let skels = &area.st.combat.summon.pets[&0][skel_pet_type];
    assert_eq!(skels.max, 3);
    assert_eq!(skels.pets, summoned[1..]);
}

/// Test weapon-dependent melee reach, wall blocking, transformed attack timing and the level
/// quest column at offset 0x30 used during resurrection.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn melee_range_reach_attack_frames_and_resurrect_quest() {
    let rules = &shared().rules;

    // 1. Levels.txt Quest column at offset 0x30 against raw installed levels.bin.
    let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let levels_bytes = archives.read(r"data\global\excel\levels.bin").unwrap().unwrap().bytes;
    let (_, level_rows) = crate::preset_resources::table_records(&levels_bytes, "levels.bin", 0x220).unwrap();
    for (id, row) in level_rows.chunks_exact(0x220).enumerate() {
        assert_eq!(rules.sorc.level_quest[id], row[0x30], "Levels.txt Quest mismatch at level {id}");
    }
    assert_eq!(rules.sorc.level_quest[8], 1, "Den of Evil (level 8) has Quest = 1");
    assert_eq!(rules.sorc.level_quest[2], 0, "Blood Moor (level 2) has Quest = 0");

    // Check two-handed thrust reach, extended reach for classes 0x102 and 0x105 and wall
    // collision.
    let mut r_2ht = installed_rules(0);
    r_2ht.class.id = 900;
    r_2ht.class.melee_rng = 0xFF;
    r_2ht.class.base_weapon = *b"2HT";
    let mut r_1hs = installed_rules(0);
    r_1hs.class.id = 901;
    r_1hs.class.melee_rng = 0xFF;
    r_1hs.class.base_weapon = *b"1HS";
    let mut r_102 = installed_rules(0);
    r_102.class.id = 902;
    r_102.class.base_id = 0x102;
    r_102.class.size_x = 1;
    let mut r_105 = installed_rules(0);
    r_105.class.id = 903;
    r_105.class.base_id = 0x105;
    r_105.class.size_x = 1;

    let game = crate::egress::frame::Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() };
    let spawns = [
        SpawnSpec { guid: 0x30, x: 100, y: 104, seed: (1, 666), room: 1, class: Some(900), creation_level: None },
        SpawnSpec { guid: 0x31, x: 100, y: 108, seed: (2, 666), room: 1, class: Some(901), creation_level: None },
        SpawnSpec { guid: 0x32, x: 106, y: 100, seed: (3, 666), room: 1, class: Some(902), creation_level: None },
        SpawnSpec { guid: 0x33, x: 108, y: 100, seed: (4, 666), room: 1, class: Some(903), creation_level: None },
    ];
    let mut area = Area::with_classes(
        installed_rules(0),
        vec![r_2ht, r_1hs, r_102, r_105],
        &game,
        &[archer_spec()],
        &spawns,
        Default::default(),
    );
    area.st.rules.states = super::sorc::installed_states().clone();
    area.st.combat.rules = Some(rules.clone());
    let u_2ht = area.st.units.iter().find(|u| u.guid == 0x30).unwrap().id;
    let u_1hs = area.st.units.iter().find(|u| u.guid == 0x31).unwrap().id;
    let u_102 = area.st.units.iter().find(|u| u.guid == 0x32).unwrap().id;
    let u_105 = area.st.units.iter().find(|u| u.guid == 0x33).unwrap().id;

    assert_eq!(area.with_ctx(|ctx| HitHost::melee_range(ctx, u_2ht)), 2, "0xFF with 2HT -> 2");
    assert_eq!(area.with_ctx(|ctx| HitHost::melee_range(ctx, u_1hs)), 0, "0xFF with 1HS -> 0");

    // Targets with base ID 0x102 or 0x105 extend melee reach by eight cells.
    assert!(area.with_ctx(|ctx| HitHost::in_melee_range(ctx, 0, u_102, 0)), "0x102 at d=5 (< 0+8) in melee range");
    assert!(!area.with_ctx(|ctx| HitHost::in_melee_range(ctx, 0, u_105, 0)), "0x105 at d=14 (not < 0+8) out of range");
    // Move u_105 to (106, 100): d = 5 -> true!
    area.st.units[u_105 as usize].pos = (106, 100);
    assert!(area.with_ctx(|ctx| HitHost::in_melee_range(ctx, 0, u_105, 0)), "0x105 at d=5 (< 0+8) in melee range");
    // Control: normal monster (base_id != 0x102/0x105) at (106, 100) is out of melee range.
    area.st.units[u_1hs as usize].pos = (106, 100);
    assert!(!area.with_ctx(|ctx| HitHost::in_melee_range(ctx, 0, u_1hs, 0)), "normal monster at d=5 out of range");

    // This target lies just within reach. A wall under mask 0x804 must still block the strike.
    area.st.units[u_1hs as usize].pos = (103, 101);
    assert!(area.with_ctx(|ctx| HitHost::in_melee_range(ctx, 0, u_1hs, 0)), "open line at d=1 is in melee range");
    for (wx, wy) in [(101, 100), (102, 100), (101, 101), (102, 101)] {
        *area.st.map.cell_at_mut(wx, wy).expect("wall cell") |= 0x04;
    }
    assert!(!area.with_ctx(|ctx| HitHost::in_melee_range(ctx, 0, u_1hs, 0)), "0x804 wall blocks melee_reach");

    // Shadow Master remains a monster in player form. With restriction flag 0x26 its attack
    // duration is zero, so the animation keeps its record speed.
    let sm_class = rules.skills[279].summon; // Shadow Master
    let sm_rules = installed_rules(sm_class);
    let sm_state = rules.skills[279].aurastate as u32;
    let mut sm_area = Area::with_classes(
        sm_rules.clone(),
        vec![sm_rules],
        &game,
        &[archer_spec()],
        &[SpawnSpec { guid: 0x40, x: 104, y: 100, seed: (5, 666), room: 1, class: Some(sm_class), creation_level: None }],
        Default::default(),
    );
    sm_area.st.rules.states = super::sorc::installed_states().clone();
    sm_area.st.combat.rules = Some(rules.clone());
    let sm = sm_area.st.units.iter().find(|u| u.guid == 0x40).unwrap().id;
    sm_area.with_ctx(|ctx| ctx.set_state(sm, sm_state, true));
    let before = sm_area.with_ctx(|ctx| ctx.mon_player_form_anim(sm, 4)).expect("Shadow Master player form anim");
    sm_area.with_ctx(|ctx| ctx.set_state(sm, 139, true)); // Werewolf carries flag 0x26.
    assert_eq!(sm_area.with_ctx(|ctx| ctx.skill_calc_attack_frames(sm)), 0, "monster SkillCalcAttackFrames returns 0");
    let after = sm_area.with_ctx(|ctx| ctx.mon_player_form_anim(sm, 4)).expect("Shadow Master player form anim");
    assert_eq!(after.speed, before.speed, "monster under state flag 0x26 keeps record.speed");
    // For players divide the whole-frame count by unarmed attack speed.
    sm_area.st.units[0].anim.frame_count = 0x1300;
    assert_eq!(sm_area.with_ctx(|ctx| ctx.skill_calc_attack_frames(0)), 0x1300 / 0x13);

    // Resurrection reads the room's quest from the level table.
    let mut quests = Quests::new(0, true, 0);
    quests.room_levels.insert(1, 8); // room 1 -> Den of Evil (level 8, Quest = 1)
    quests.room_levels.insert(2, 2); // room 2 -> Blood Moor (level 2, Quest = 0)
    area.st.quests = Some(Box::new(quests));
    area.st.units[u_2ht as usize].room = Some(1);
    area.st.units[u_1hs as usize].room = Some(2);
    assert!(area.with_ctx(|ctx| ctx.resurrect_unit(u_2ht)));
    assert!(area.with_ctx(|ctx| ctx.resurrect_unit(u_1hs)));
    let quests = area.st.quests.as_ref().unwrap();
    let attached_den = quests.attached.get(&UnitRef { unit_type: 1, guid: 0x30 });
    assert_eq!(attached_den.map(|v| v.as_slice()), Some(&[1u8][..]), "Den of Evil resurrection attaches Quest 1");
    assert!(!quests.attached.contains_key(&UnitRef { unit_type: 1, guid: 0x31 }), "Blood Moor (Quest 0) attaches nothing");
}

/// Apply Druid form motion to live walking and running paths and check the resulting steps.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn druid_form_motion_on_live_walk() {
    let (mut area, _) = class_area(5, &[(WEREWOLF, 5), (WEREBEAR, 5)], 500, &[]);
    area.st.rules.states = super::sorc::installed_states().clone();
    area.st.units[0].set(stat::VELOCITYPERCENT, 100);

    // Human Druid baseline: apply_form_motion returns None.
    assert!(area.apply_form_motion(0, pmode::WALK).is_none());
    assert!(area.apply_form_motion(0, pmode::RUN).is_none());

    // Measure 10-frame path travel at a given velocity on a fresh clone of the live area map.
    let walk_10_frames = |area: &Area, velocity: i32| -> i32 {
        let mut map = area.st.map.clone();
        let mut path = DynamicPath::new_player(100, 100, map.room_at(100, 100), 2);
        path.set_sp1(120, 100);
        path.calculate_path(&mut PathEnv { map: &mut map, target: None, owner_collision_removable: true, can_be_in_town: true, seed: None }, false);
        path.set_velocities(velocity);
        for _ in 0..10 {
            path.advance_unit_along_path(&mut PathEnv { map: &mut map, target: None, owner_collision_removable: true, can_be_in_town: true, seed: None }, 0x400);
        }
        i32::from(path.subtile()[0]) - 100
    };
    let human_run_dist = walk_10_frames(&area, 9 << 8);

    // Transform into Werewolf: check Walk and Run motion, animation record, velocity, and live path.
    area.with_ctx(|ctx| ctx.druid_do(0, WEREWOLF, 5));
    let wolf_walk = area.apply_form_motion(0, pmode::WALK).expect("Werewolf walk form_motion");
    assert_eq!(wolf_walk.mode, 2);
    assert_eq!(area.st.units[0].anim.record.name, wolf_walk.record);
    assert_eq!(area.st.units[0].anim.speed, wolf_walk.speed);
    let wolf_run = area.apply_form_motion(0, pmode::RUN).expect("Werewolf run form_motion");
    assert_eq!(wolf_run.mode, 0xF);
    assert_eq!(wolf_run.run_bonus, Some(50)); // Druid charstats walk 6 / run 9 -> +50%
    assert_eq!(area.st.units[0].anim.record.name, wolf_run.record);
    assert_eq!(area.st.units[0].anim.speed, wolf_run.speed);
    assert!(wolf_run.velocity > wolf_walk.velocity, "Werewolf run velocity {} > walk {}", wolf_run.velocity, wolf_walk.velocity);
    let wolf_walk_dist = walk_10_frames(&area, wolf_walk.velocity);
    let wolf_run_dist = walk_10_frames(&area, wolf_run.velocity);
    assert!(wolf_run_dist > wolf_walk_dist && wolf_walk_dist > 0, "wolf run {wolf_run_dist} > walk {wolf_walk_dist}");
    assert_eq!(wolf_run_dist, human_run_dist, "Werewolf MonStats Velocity 6 + 50% run matches human Druid 9 << 8");

    // Transform into Werebear (cast once clears Werewolf, cast twice enters Werebear):
    area.with_ctx(|ctx| {
        ctx.druid_do(0, WEREBEAR, 5);
        ctx.druid_do(0, WEREBEAR, 5);
    });
    let bear_walk = area.apply_form_motion(0, pmode::WALK).expect("Werebear walk form_motion");
    let bear_run = area.apply_form_motion(0, pmode::RUN).expect("Werebear run form_motion");
    assert_eq!(bear_walk.mode, 2);
    assert_eq!(bear_run.mode, 0xF);
    assert_eq!(bear_run.run_bonus, Some(50));
    assert_ne!(bear_run.record, wolf_run.record, "Werebear uses its own TG record, not Werewolf 40");
    assert_eq!(area.st.units[0].anim.record.name, bear_run.record);
    let bear_run_dist = walk_10_frames(&area, bear_run.velocity);
    assert!(bear_run_dist > 0);

    let form_speeds: Vec<usize> = area
        .st
        .combat
        .druid
        .log
        .iter()
        .filter_map(|e| if let skill_druid::DruidEvent::FormSpeed { mode, .. } = *e { Some(mode) } else { None })
        .collect();
    assert_eq!(form_speeds, vec![2, 0xF, 2, 0xF], "FormSpeed logged for every Walk/Run apply");
}

// ---- Batched TCP test helpers ----

#[derive(Clone, Copy)]
enum Action {
    /// 0x3C select skill on left (`left = true`) or right (`left = false`) hand.
    Select { left: bool, skill: i32, owner: u32 },
    /// 0x0C / 0x0F right skill on location.
    RightAt { opcode: u8, x: i32, y: i32, gap: u32 },
    /// 0x0D / 0x0E / 0x10 / 0x11 right skill on unit.
    RightUnit { opcode: u8, unit_type: u32, guid: u32, gap: u32 },
    /// 0x60 weapon swap.
    Swap { gap: u32 },
}

struct TcpRun {
    own: Vec<Vec<u8>>,
    observer: Vec<Vec<u8>>,
    report: EncounterReport,
}

fn serve_script_with_classes(
    config: EncounterHost,
    classes: Vec<Rules>,
    archer_script: Vec<u8>,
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
    let archer = read(archer_script);
    let observer = read(logon(4, b"Observer"));
    let report = server.join().unwrap().unwrap();
    (archer.join().unwrap(), observer.join().unwrap(), report)
}

fn run_tcp(
    class: u8,
    levels: &[(i32, i32)],
    mana: i32,
    frames: u32,
    spawns: &[(u32, i32, i32, Rules)],
    loot: Option<LootConfig>,
    actions: &[Action],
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
            Action::Select { left, skill: s, owner } => {
                config.commands.push((frame, Command::SelectSkill { client: 0 }));
                script.push(0x3C);
                script.extend((s as u16).to_le_bytes());
                script.extend((if left { 0x8000u16 } else { 0u16 }).to_le_bytes());
                script.extend(owner.to_le_bytes());
                frame += 3;
            }
            Action::RightAt { opcode, x, y, gap } => {
                config.commands.push((frame, Command::RightSkillOnLocation { client: 0, opcode }));
                script.push(opcode);
                script.extend((x as u16).to_le_bytes());
                script.extend((y as u16).to_le_bytes());
                frame += gap;
            }
            Action::RightUnit { opcode, unit_type, guid, gap } => {
                config.commands.push((frame, Command::RightSkillOnUnit { client: 0, opcode }));
                script.push(opcode);
                script.extend(unit_type.to_le_bytes());
                script.extend(guid.to_le_bytes());
                frame += gap;
            }
            Action::Swap { gap } => {
                config.commands.push((frame, Command::MoveItem { client: 0, opcode: 0x60 }));
                script.push(0x60);
                frame += gap;
            }
        }
    }
    let level_map: BTreeMap<i32, i32> = levels.iter().copied().collect();
    let class_i = i32::from(class);
    let (own, observer, report) = serve_script_with_classes(config, classes, script, move |area| {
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
    count_state_on(stream, unit_type, guid, state) > 0
}

fn count_state_on(stream: &[Vec<u8>], unit_type: u8, guid: u32, state: u8) -> usize {
    stream
        .iter()
        .filter(|p| {
            p.len() >= 7
                && p[1] == unit_type
                && p[2..6] == guid.to_le_bytes()
                && ((p[0] == 0xA7 && p[6] == state) || (p[0] == 0xA8 && p.len() > 7 && p[7] == state))
        })
        .count()
}

fn count_state_off(stream: &[Vec<u8>], unit_type: u8, guid: u32, state: u8) -> usize {
    stream
        .iter()
        .filter(|p| p.first() == Some(&0xA9) && p.len() >= 7 && p[1] == unit_type && p[2..6] == guid.to_le_bytes() && p[6] == state)
        .count()
}

fn cast_levels_right(stream: &[Vec<u8>], skill_id: u16) -> Vec<u8> {
    stream
        .iter()
        .filter(|p| matches!(p[0], 0x4C | 0x4D) && p.len() >= 11 && p[2..6] == ARCHER_GUID.to_le_bytes() && p[6..8] == skill_id.to_le_bytes())
        .map(|p| if p[0] == 0x4D { p[10] } else { p[8] })
        .collect()
}

fn check_monster_track(report: &EncounterReport, observer: &[Vec<u8>], guid: u32, at: (i32, i32), who: &str, fails: &mut Vec<String>) {
    let track: Vec<(u32, (i32, i32))> = report.summon_tracks.iter().filter(|t| t.1 == guid).map(|t| (t.0, t.2)).collect();
    let mut prev = (0u32, at);
    for &(f, pos) in &track {
        let span = f.saturating_sub(prev.0).max(1) as i32;
        if (pos.0 - prev.1.0).abs() > 2 * span || (pos.1 - prev.1.1).abs() > 2 * span {
            fails.push(format!("{who}: {guid:#x} jumps {:?} -> {pos:?} at frame {f}", prev.1));
            break;
        }
        prev = (f, pos);
    }
    let held: BTreeSet<(i32, i32)> = track.iter().map(|t| t.1).chain([at]).collect();
    let seen = wire_positions(observer, guid);
    if seen.is_empty() {
        fails.push(format!("{who}: {guid:#x} never reached observer"));
    }
    if let Some(p) = seen.iter().find(|p| !held.contains(p)) {
        fails.push(format!("{who}: {guid:#x} at {p:?} on observer, never on server: {track:?}"));
    }
}

/// Batch the observable AI, movement and charged skill cases over TCP with an observer.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn ai_pet_reach_tcp_cases() {
    let rules = &shared().rules;
    let table = monstats_table();
    let mut fails: Vec<String> = Vec::new();

    // ---- Case A: Cloak of Shadows AI switch over TCP (via right-hand 0x0C) ----
    let zombie = installed_rules(0);
    let run_cloak = run_tcp(
        6,
        &[(CLOAK_OF_SHADOWS, 1)],
        200 << 8,
        140,
        &[(0x20, 108, 100, zombie.clone())],
        None,
        &[
            Action::Select { left: false, skill: CLOAK_OF_SHADOWS, owner: OWN },
            Action::RightAt { opcode: 0x0C, x: 108, y: 100, gap: 20 },
        ],
        |_| {},
    );
    let dim_thinks = run_cloak
        .report
        .events
        .iter()
        .filter(|e| matches!(e, Event::Think { function: "ThinkSpecialDimVision", .. }))
        .count();
    if !has_state_on(&run_cloak.observer, 0, ARCHER_GUID, 153)
        || !has_state_on(&run_cloak.observer, 1, 0x20, 156)
        || dim_thinks == 0
    {
        fails.push(format!("Cloak TCP: dim_thinks={dim_thinks}, states on observer 153={} 156={}",
            has_state_on(&run_cloak.observer, 0, ARCHER_GUID, 153),
            has_state_on(&run_cloak.observer, 1, 0x20, 156)));
    }

    // Choose a Fallen Shaman whose missile allows Chilling Armor reflection.
    let shaman_id = (0..table.len() as i32)
        .find(|&id| {
            table.ai(id).is_some_and(|r| {
                r.ai == 13
                    && r.skills[1] >= 0
                    && rules.skills.get(r.skills[1] as usize).is_some_and(|s| {
                        let m = s.srvmissile[0];
                        m >= 0 && rules.missiles.get(m as usize).is_some_and(|mr| mr.flags & 0x200 != 0)
                    })
            })
        })
        .expect("Fallen Shaman with retaliatable missile (flags & 0x200)");
    let shaman_rules = installed_rules(shaman_id);
    let chill_bolt = rules.skills[CHILLING_ARMOR as usize].srvmissile[1] as usize;
    let run_chill = run_tcp(
        1,
        &[(CHILLING_ARMOR, 5)],
        300 << 8,
        240,
        &[(0x30, 108, 100, shaman_rules)],
        None,
        &[
            Action::Select { left: false, skill: CHILLING_ARMOR, owner: OWN },
            Action::RightAt { opcode: 0x0C, x: 100, y: 100, gap: 20 },
        ],
        |_| {},
    );
    let armor_state = has_state_on(&run_chill.observer, 0, ARCHER_GUID, 20);
    let chill_procs = run_chill
        .report
        .sorc
        .iter()
        .filter(|e| matches!(e, skill_sor::SorcEvent::UnitEvent { kind: 0, unit: 0, func: 1, result: 1, .. }))
        .count();
    let chill_bolts = run_chill
        .report
        .missiles
        .iter()
        .filter(|e| matches!(e, MissileEvent::Launch { owner: 0, missile, .. } if *missile == chill_bolt))
        .count();
    let chill_hits = run_chill
        .report
        .events
        .iter()
        .filter(|e| matches!(e, Event::Hit { attacker: 0, victim, .. } if *victim != 0))
        .count();
    let shaman_cold = has_state_on(&run_chill.observer, 1, 0x30, STATE_COLD as u8);
    if !armor_state || chill_procs == 0 || chill_bolts == 0 || chill_hits == 0 || !shaman_cold {
        fails.push(format!(
            "Chilling Armor TCP: state20={armor_state} procs={chill_procs} bolts={chill_bolts} hits={chill_hits} shaman_cold={shaman_cold}"
        ));
    }
    check_monster_track(&run_chill.report, &run_chill.observer, 0x30, (108, 100), "Chilling Armor Shaman", &mut fails);

    // Siege Beast uses its first skill for Stomp. Check its second skill, Charge, alongside both
    // Claw Viper variants and Duriel.
    let is_charge_skill = |s: i16| {
        s >= 0 && rules.skills.get(s as usize).is_some_and(|sk| sk.srvstfunc == 31 || sk.srvdofunc == 67)
    };
    let find_charge_class = |ai_id: i16| -> i32 {
        (0..table.len() as i32)
            .find(|&id| table.ai(id).is_some_and(|r| r.ai == ai_id && r.skills.iter().any(|&s| is_charge_skill(s))))
            .unwrap_or_else(|| panic!("no MonStats row with AI {ai_id} and a Charge skill (st 31 / do 67)"))
    };
    let viper_id = find_charge_class(16); // Claw Viper
    let viper_ex_id = find_charge_class(142); // Alternate Claw Viper
    let duriel_id = 0xD3; // Duriel uses Charge with Param4 set to 0xF.
    let siege_id = (0..table.len() as i32)
        .find(|&id| table.ai(id).is_some_and(|r| r.ai == 115 && r.skills.iter().any(|&s| is_charge_skill(s))))
        .expect("SiegeBeast row with AI 115 and Charge in skills");
    let charge_casters: Vec<(u32, (i32, i32), i32, &str)> = vec![
        (0x40, (106, 100), viper_id, "ThinkClawViper"),
        (0x41, (100, 92), viper_ex_id, "ThinkClawViperEx"),
        (0x42, (94, 100), duriel_id, "ThinkDuriel"),
        (0x43, (100, 107), siege_id, "ThinkSiegeBeast"),
    ];
    let charge_spawns: Vec<(u32, i32, i32, Rules)> =
        charge_casters.iter().map(|&(guid, at, class, _)| (guid, at.0, at.1, installed_rules(class))).collect();
    let run_charge = run_tcp(4, &[], 500 << 8, 2000, &charge_spawns, None, &[], |area| {
        // Hell difficulty (2): raises ClawViperEx aip[1] to 15 and SiegeBeast aip[2]/aip[4] to 3%.
        area.st.rules.difficulty = 2;
        for c in &mut area.st.classes {
            c.difficulty = 2;
        }
    });
    for &(guid, at, class, think) in &charge_casters {
        let cr = installed_rules(class);
        let units: BTreeSet<UnitId> = run_charge
            .report
            .events
            .iter()
            .filter_map(|e| if let Event::Think { unit, function, .. } = e { (*function == think).then_some(*unit) } else { None })
            .collect();
        let modes: BTreeSet<u32> = run_charge
            .report
            .events
            .iter()
            .filter_map(|e| if let Event::Mode { unit, mode, .. } = e { units.contains(unit).then_some(*mode) } else { None })
            .collect();
        let unported: Vec<&Event> = run_charge
            .report
            .events
            .iter()
            .filter(|e| matches!(e, Event::Unported { unit, .. } if units.contains(unit)))
            .collect();
        let charge_modes: Vec<u32> = cr
            .ai
            .skills
            .iter()
            .zip(cr.ai.sk_mode.iter())
            .filter(|&(&s, _)| is_charge_skill(s) || (think == "ThinkSiegeBeast" && s >= 0))
            .map(|(_, &m)| u32::from(m))
            .collect();
        if units.is_empty() || charge_modes.is_empty() || !charge_modes.iter().any(|m| modes.contains(m)) || !unported.is_empty() {
            fails.push(format!(
                "Charge TCP {think} class {class}: units={units:?} want_modes={charge_modes:?} got_modes={modes:?} skills={:?} aip={:?} unported={unported:?}",
                cr.ai.skills, cr.ai.aip
            ));
        }
        check_monster_track(&run_charge.report, &run_charge.observer, guid, at, think, &mut fails);
    }
    // Also exercise SiegeBeast's Charge row (skills[1] = 107) directly over a live monster path.
    let siege_rules = installed_rules(siege_id);
    let siege_charge_skill = i32::from(siege_rules.ai.skills[1]);
    assert!(is_charge_skill(siege_charge_skill as i16), "SiegeBeast skills[1] is Charge");
    let run_siege_charge = run_tcp(4, &[], 500 << 8, 40, &[(0x44, 108, 100, siege_rules)], None, &[], move |area| {
        let sb = area.st.units.iter().find(|u| u.guid == 0x44).unwrap().id;
        area.st.units[sb as usize].target = Some(0);
        assert!(area.with_ctx(|ctx| ctx.pal_start(sb, siege_charge_skill, 1)), "SiegeBeast Charge start");
        assert!(area.st.units[sb as usize].states.get(18), "SiegeBeast enters STATE_skill_move");
    });
    if !has_state_on(&run_siege_charge.observer, 1, 0x44, 18) {
        fails.push("SiegeBeast Charge: STATE_skill_move (18) not sent on observer".into());
    }

    // ---- Case D: Right-hand charged skill (0x0C / 0x0F), Attack fallback at XY, and right-hand unit casts (0x0D/0x0E/0x10/0x11) ----
    let wand_guid = {
        let mut probe = Loot::new(loot_data(), LOOT_SEED);
        carry(&mut probe, b"wnd ", |_| {})
    };
    let mut tough_zombie = zombie.clone();
    tough_zombie.class.min_hp = [5000; 3];
    tough_zombie.class.max_hp = [5000; 3];
    let run_right = run_tcp(
        1,
        &[],
        0,
        280,
        &[(0x50, 102, 100, tough_zombie)],
        Some(LootConfig { data: loot_data(), forced_seed: LOOT_SEED, ground: Vec::new(), carried: Vec::new() }),
        &[
            Action::Select { left: false, skill: FIRE_BOLT, owner: wand_guid },
            Action::RightAt { opcode: 0x0C, x: 106, y: 100, gap: 25 },
            Action::RightAt { opcode: 0x0F, x: 106, y: 100, gap: 25 },
            // The third cast uses Attack because the last charge reset the right hand.
            Action::RightAt { opcode: 0x0C, x: 106, y: 100, gap: 25 },
            // Also exercise right-hand unit cast opcodes 0x0D / 0x0E / 0x10 / 0x11 (with Attack on right hand).
            Action::RightUnit { opcode: 0x0D, unit_type: 1, guid: 0x50, gap: 25 },
            Action::RightUnit { opcode: 0x0E, unit_type: 1, guid: 0x50, gap: 25 },
            Action::RightUnit { opcode: 0x10, unit_type: 1, guid: 0x50, gap: 25 },
            Action::RightUnit { opcode: 0x11, unit_type: 1, guid: 0x50, gap: 25 },
        ],
        |area| {
            equip_charged_wand(area, 1, FIRE_BOLT, 3, 2, 5, 1);
            // Freeze zombie AI so it stays at (102, 100) without interrupting the caster.
            if let Some(z) = area.st.units.iter_mut().find(|u| u.guid == 0x50) {
                z.ai = None;
            }
        },
    );
    let right_levels = cast_levels_right(&run_right.observer, FIRE_BOLT as u16);
    let right_bolts = run_right
        .report
        .missiles
        .iter()
        .filter(|e| matches!(e, MissileEvent::Launch { owner: 0, missile, .. } if *missile == rules.skills[FIRE_BOLT as usize].srvmissile[0] as usize))
        .count();
    let updates: Vec<u32> = [(5u32 << 8) | 1, 5 << 8]
        .into_iter()
        .filter(|&v| {
            let d = update_item_stats(wand_guid, true, STAT_ITEM_CHARGED_SKILL, v, CHARGE_LAYER_FIREBOLT as u16);
            run_right.own.iter().filter(|p| p[..] == d[..usize::from(d[1])]).count() == 1
        })
        .collect();
    let attack_modes = run_right
        .report
        .events
        .iter()
        .filter(|e| matches!(e, Event::Mode { unit: 0, mode, .. } if *mode == pmode::ATTACK1))
        .count();
    let unported_right: Vec<&str> = run_right
        .report
        .events
        .iter()
        .filter_map(|e| if let Event::Unported { what, .. } = e { Some(*what) } else { None })
        .collect();
    if right_levels != [3, 3]
        || right_bolts != 2
        || updates != [0x501, 0x500]
        || run_right.report.final_mana.first() != Some(&0)
        || attack_modes < 5
        || !unported_right.is_empty()
    {
        fails.push(format!(
            "Right-hand charges & Attack XY TCP: levels={right_levels:?} bolts={right_bolts} updates={updates:x?} mana={:?} attack_modes={attack_modes} unported={unported_right:?}",
            run_right.report.final_mana
        ));
    }

    // Weapon swap 0x60 restores each set's skill selection and restarts the right-hand aura over
    // TCP.
    let might_state = rules.skills[MIGHT as usize].aurastate as u8;
    let fanat_state = rules.skills[FANATICISM as usize].aurastate as u8;
    let run_swap = run_tcp(
        3,
        &[(ZEAL, 5), (SACRIFICE, 5), (MIGHT, 5), (FANATICISM, 5)],
        300 << 8,
        240,
        &[(0x60, 108, 100, zombie)],
        Some(LootConfig { data: loot_data(), forced_seed: LOOT_SEED, ground: Vec::new(), carried: Vec::new() }),
        &[
            // Set 0: Zeal (left), Might (right)
            Action::Select { left: true, skill: ZEAL, owner: OWN },
            Action::Select { left: false, skill: MIGHT, owner: OWN },
            // Swap to Set 1 (default Attack/Attack -> Might turns off)
            Action::Swap { gap: 15 },
            // Set 1: Sacrifice (left), Fanaticism (right) -> Fanaticism turns on
            Action::Select { left: true, skill: SACRIFICE, owner: OWN },
            Action::Select { left: false, skill: FANATICISM, owner: OWN },
            // Switching back restores Zeal and Might and replaces Fanaticism with Might.
            Action::Swap { gap: 15 },
            // Swap back to Set 1 -> restores Sacrifice + Fanaticism; Might turns off, Fanaticism turns on!
            Action::Swap { gap: 15 },
        ],
        |area| {
            area.st.units[0].set(stat::STRENGTH, 100);
            area.st.units[0].set(stat::DEXTERITY, 100);
            area.st.units[0].set(stat::LEVEL, 30);
            let _sword = carry(area.st.loot.as_mut().unwrap(), b"ssd ", |i| {
                equipped(4)(i);
                i.set(STAT_ITEM_ALLSKILLS, 1);
            });
            let _axe = carry(area.st.loot.as_mut().unwrap(), b"hax ", equipped(11));
        },
    );
    let swap_97_own = run_swap.own.iter().filter(|p| p.first() == Some(&0x97)).count();
    let swap_97_obs = run_swap.observer.iter().filter(|p| p.first() == Some(&0x97)).count();
    let might_on = count_state_on(&run_swap.observer, 0, ARCHER_GUID, might_state);
    let might_off = count_state_off(&run_swap.observer, 0, ARCHER_GUID, might_state);
    let fanat_on = count_state_on(&run_swap.observer, 0, ARCHER_GUID, fanat_state);
    let fanat_off = count_state_off(&run_swap.observer, 0, ARCHER_GUID, fanat_state);
    // Each swap sends the observer 0x23 selections for Zeal and Might or Sacrifice and
    // Fanaticism.
    let obs_set_skills: Vec<(u8, u16)> = run_swap
        .observer
        .iter()
        .filter(|p| p.first() == Some(&0x23) && p.len() == 13 && p[2..6] == ARCHER_GUID.to_le_bytes())
        .map(|p| (p[6], u16::from_le_bytes([p[7], p[8]])))
        .collect();
    let expected_obs_23 = vec![
        (1, 0),
        (0, 0),
        (1, ZEAL as u16),
        (0, MIGHT as u16),
        (1, SACRIFICE as u16),
        (0, FANATICISM as u16),
    ];
    if swap_97_own != 3
        || swap_97_obs != 0
        || might_on < 2
        || might_off < 2
        || fanat_on < 2
        || fanat_off < 1
        || obs_set_skills != expected_obs_23
    {
        fails.push(format!(
            "Weapon swap aura TCP: 0x97 own={swap_97_own} obs={swap_97_obs}, might on/off={might_on}/{might_off}, fanat on/off={fanat_on}/{fanat_off}, obs 0x23={obs_set_skills:?} want {expected_obs_23:?}"
        ));
    }

    assert!(fails.is_empty(), "{}", fails.join("\n\n"));
}

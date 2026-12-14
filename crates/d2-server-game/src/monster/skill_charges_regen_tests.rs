//! Holy Shield defense and blocking, Warmth recovery, Blood Mana, charged skills and weapon requirements.

use std::collections::BTreeMap;

use super::super::can_use::{CANUSE_OK, CANUSE_WEAPON};
use super::super::item_charges::{self, ChargedSkill, STAT_ITEM_CHARGED_SKILL};
use super::super::skill_druid::DruidEvent;
use super::inventory_moves::{LOOT_SEED, carry, equipped, loot_area, loot_data, player_anim};
use super::*;
use crate::item::affix::ModList;
use crate::item::ground::Loot;
use crate::item::stack::update_item_stats;
use crate::monster::encounter::LootConfig;
use crate::monster::hit::HitHost;
use crate::monster::live::combat::item_bridge;

const HOLY_SHIELD: i32 = 117;
const DEFIANCE: i32 = 104;
const WARMTH: i32 = 37;
const FIRE_BOLT: i32 = 36;
const MULTIPLE_SHOT: i32 = 12;
const WAR_CRY: i32 = 154;
const BLADE_FURY: i32 = 266;
/// Armor percentages, armor override and bonus to all skills.
const STAT_ITEM_ARMOR_PERCENT: u32 = 16;
const STAT_SKILL_ARMOR_PERCENT: u32 = 171;
const STAT_ARMOR_OVERRIDE_PERCENT: u32 = 182;
const STAT_ITEM_ALLSKILLS: u32 = 127;
/// Sorceress mana regeneration at CharStats offset 0x3A.
const SORCERESS_MANA_REGEN: u8 = 120;
/// The wand grants level-three Fire Bolt with two of five charges.
const CHARGE_LEVEL: i32 = 3;
const CHARGE_LAYER: u32 = ((FIRE_BOLT as u32) << 6) | CHARGE_LEVEL as u32;
const CHARGE_VALUE: i32 = (5 << 8) | 2;

fn charge_area(class: i32, levels: &[(i32, i32)]) -> (Area, UnitId) {
    let mut area = area_with_zombie();
    area.st.combat.rules = Some(shared().rules.clone());
    area.st.rules.states = super::sorc::installed_states().clone();
    area.st.rules.class.flags2 |= 1 << 9;
    area.st.combat.skill_levels.insert(0, levels.iter().copied().collect());
    area.st.units[0].class = class;
    area.st.units[0].set(cstat::MANA, 50_000);
    let i = shared();
    area.st.combat.arms.insert(0, ctables::arms(&i.anim, class, None, None));
    let z = area.st.units.iter().position(|u| u.kind == UNIT_MONSTER && u.guid == ZOMBIE_GUID).unwrap() as UnitId;
    area.st.units[0].room = area.st.units[z as usize].room;
    (area, z)
}

/// Give the wand charged Fire Bolt and a separate bonus to all skills.
fn charge_list(value: i32) -> ModList {
    ModList { state: 0, flags: 0x40, stats: vec![(STAT_ITEM_ALLSKILLS << 16, 1), ((STAT_ITEM_CHARGED_SKILL << 16) | CHARGE_LAYER, value)] }
}

fn charge_wand(area: &mut Area, class: i32, value: i32) -> u32 {
    let loot = area.st.loot.as_mut().unwrap();
    let guid = carry(loot, b"wnd ", equipped(4));
    let wand = loot.inventory(0).items.iter_mut().find(|i| i.guid == guid).unwrap();
    wand.mods.push(charge_list(value));
    area.st.combat.player_anim = Some(player_anim());
    area.st.combat.arms.insert(0, ctables::arms(&player_anim().0, class, None, None));
    item_bridge::sync_arms(&mut area.st, 0);
    guid
}

fn wand_value(area: &mut Area, guid: u32) -> i32 {
    let wand = area.st.loot.as_mut().unwrap().inventory(0).items.iter().find(|i| i.guid == guid).unwrap().clone();
    wand.mods.last().unwrap().get(STAT_ITEM_CHARGED_SKILL, CHARGE_LAYER)
}

/// Holy Shield adds defense only with a valid skill list and equipped shield. Apply the armor
/// override last. Block uses dexterity and level and is capped at 75 percent.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn holy_shield_defense_and_block() {
    let i = shared();
    let mut fails = Vec::new();
    // (level, Defiance, defense with shield, without shield, override 50, block rate)
    for (level, defiance, shield_w, bare_w, over_w, block_w) in [(1, 0, 154, 126, 231, 26), (5, 0, 220, 126, 330, 31), (10, 4, 368, 126, 552, 33)] {
        let mut levels = vec![(HOLY_SHIELD, level)];
        if defiance > 0 {
            levels.push((DEFIANCE, defiance));
        }
        let (mut area, _) = charge_area(3, &levels);
        area.st.combat.arms.insert(0, ctables::arms(&i.anim, 3, None, Some(item(i, b"buc", 0x77, &[]))));
        area.st.combat.shields.push(0);
        let u = &mut area.st.units[0];
        u.set(stat::ARMORCLASS, 100);
        u.set(stat::DEXTERITY, 40);
        u.set(STAT_SKILL_ARMOR_PERCENT, 10);
        u.set(STAT_ITEM_ARMOR_PERCENT, 5);
        u.set(stat::TOBLOCK, 20);
        u.set(stat::LEVEL, 30);
        let block_before = area.with_ctx(|ctx| ctx.player_block_rate(0, 1));
        if block_before != 20 {
            fails.push(format!("L{level}: block before Holy Shield {block_before} want 20"));
        }
        area.with_ctx(|ctx| ctx.sorc_do(0, HOLY_SHIELD, level));
        if !area.st.units[0].state(101) {
            fails.push(format!("L{level}: STATE_holyshield off after the cast"));
        }
        let got = area.with_ctx(|ctx| HitHost::defense(ctx, 0));
        if got != shield_w {
            fails.push(format!("L{level} Defiance {defiance}: defense {got} want {shield_w}"));
        }
        let block = area.with_ctx(|ctx| ctx.player_block_rate(0, 1));
        if block != block_w {
            fails.push(format!("L{level}: block {block} want {block_w}"));
        }
        area.st.units[0].set(STAT_ARMOR_OVERRIDE_PERCENT, 50);
        let got = area.with_ctx(|ctx| HitHost::defense(ctx, 0));
        if got != over_w {
            fails.push(format!("L{level}: defense with override 50 {got} want {over_w}"));
        }
        area.st.units[0].set(STAT_ARMOR_OVERRIDE_PERCENT, 0);
        // Removing the shield also removes this defense contribution.
        area.st.combat.arms.insert(0, ctables::arms(&i.anim, 3, None, None));
        area.st.combat.shields.clear();
        let got = area.with_ctx(|ctx| HitHost::defense(ctx, 0));
        if got != bare_w {
            fails.push(format!("L{level}: defense without a shield {got} want {bare_w}"));
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// Warmth grants 30 percent mana recovery at level one and 78 at level five.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn warmth_regen_vectors() {
    let mut fails = Vec::new();
    for (level, bonus_w, frames_w) in
        [(0, 0, [2577, 2594, 2611, 2628, 2645]), (1, 30, [2582, 2604, 2626, 2648, 2670]), (5, 78, [2590, 2620, 2650, 2680, 2710])]
    {
        let levels: Vec<(i32, i32)> = if level > 0 { vec![(WARMTH, level)] } else { vec![] };
        let (mut area, _) = charge_area(1, &levels);
        let _ = skill_cast::apply_passive_skills(&mut area.st, 0);
        area.st.units[0].set(cstat::MANA, 10 << 8);
        area.st.units[0].set(cstat::MAXMANA, 200 << 8);
        let mut game = crate::egress::frame::Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() };
        sync_out(&mut area.st, &mut game);
        let vitals = game.clients[0].unit.as_mut().unwrap();
        if vitals.manarecoverybonus != bonus_w {
            fails.push(format!("Warmth L{level}: manarecoverybonus {} want {bonus_w}", vitals.manarecoverybonus));
        }
        vitals.charstats_mana_regen = Some(SORCERESS_MANA_REGEN);
        let mut got = [0; 5];
        for g in &mut got {
            crate::egress::vitals::regen_mana(vitals);
            *g = vitals.mana;
        }
        if got != frames_w {
            fails.push(format!("Warmth L{level}: regen {got:?} want {frames_w:?}"));
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn teleport_payment_and_mana_regen_follow_marker_arming_order() {
    use crate::egress::frame::{PlayerTimer, place_player, set_event};
    use crate::egress::vitals::PotionList;

    const TELEPORT: i32 = 54;
    const MAX: i32 = 200 << 8;
    const COST: i32 = 24 << 8;
    const TICK: i32 = MAX / (25 * SORCERESS_MANA_REGEN as i32);
    for (replace, deficit, potion) in [(false, 0, 0), (false, 5, 0), (false, 0, 32), (true, 0, 0)] {
        let (mut area, _) = charge_area(1, &[(TELEPORT, 1)]);
        area.st.combat.level_id = 2;
        area.st.units[0].class_id = 1;
        let mut game = Game { clients: vec![placed_archer()], ..Default::default() };
        game.clients[0].class = 1;
        place_player(&mut game, 0, 1, vec![1]);
        let unit = game.clients[0].unit.as_mut().unwrap();
        unit.mana = MAX;
        unit.max_mana = MAX;
        unit.charstats_mana_regen = Some(SORCERESS_MANA_REGEN);
        area.select_skill(0, TELEPORT, false);
        area.player_right_skill_at(&game, 0, 106, 100);
        area.write_back_command_costs(&mut game, 0);
        let (marker, kind, data) = area.timers.pending_delayed(TimerFamily::Player)
            .find(|(_, t)| t.unit == 0 && t.kind == EVENT_MODE_CHANGE && matches!(t.arg1, 1 | 2))
            .map(|(at, t)| (at as u32, t.arg1, t.arg2)).expect("cast marker");
        assert!(marker > 1);
        while game.frame + 1 < marker {
            area.game_loop(&mut game).unwrap();
            assert_eq!(game.clients[0].unit.unwrap().mana, MAX);
        }
        if replace {
            // The replacement is queued behind the tick, even at the same deadline.
            area.with_ctx(|ctx| {
                ctx.remove_kind(0, EVENT_MODE_CHANGE);
                ctx.set_event_kind(0, EVENT_MODE_CHANGE, marker, kind, data);
            });
        }
        let unit = game.clients[0].unit.as_mut().unwrap();
        unit.mana -= deficit;
        if potion != 0 {
            unit.manarecovery = potion;
            unit.mana_pot = Some(PotionList { regen: potion, expire_frame: marker as i32, ..Default::default() });
            set_event(&mut game, 0, PlayerTimer::StatListExpiry, marker);
        }
        area.game_loop(&mut game).unwrap();
        let expected = MAX - COST + if replace { 0 } else { TICK + potion - deficit };
        assert_eq!(area.st.units[0].pos, (106, 100));
        assert_eq!(area.st.units[0].stat(cstat::MANA), expected);
        assert_eq!(game.clients[0].unit.unwrap().mana, expected);
        area.game_loop(&mut game).unwrap();
        assert_eq!(game.clients[0].unit.unwrap().mana, expected + TICK);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn prayer_suppresses_natural_mana_recovery_in_timer_order_until_right_switch() {
    use crate::egress::frame::place_player;

    const PRAYER: i32 = 99;
    const MAX: i32 = 120 << 8;
    const NATURAL: i32 = MAX / (120 * 25);
    const FLAT: i32 = 4;
    for select_early in [true, false] {
        let (mut area, _) = charge_area(3, &[(PRAYER, 1)]);
        let mut game = Game { frame: 49, clients: vec![placed_archer()], ..Default::default() };
        area.st.frame = game.frame;
        game.clients[0].class = 3;
        area.st.units[0].class_id = 3;
        place_player(&mut game, 0, 1, vec![1]);
        let unit = game.clients[0].unit.as_mut().unwrap();
        unit.hitpoints = 50 << 8;
        unit.max_life = 100 << 8;
        unit.mana = 10 << 8;
        unit.max_mana = MAX;
        unit.charstats_mana_regen = Some(120);
        unit.manarecovery = FLAT;

        // Both selections pulse at 51. Frame 50 rearms recovery for that same frame.
        if select_early {
            area.select_skill(0, PRAYER, false);
        }
        area.game_loop(&mut game).unwrap();
        let before = (10 << 8) + NATURAL + FLAT;
        assert_eq!(game.clients[0].unit.unwrap().mana, before);
        if !select_early {
            area.select_skill(0, PRAYER, false);
        }
        area.game_loop(&mut game).unwrap();
        // Level one costs one mana for the heal and one for the periodic cast.
        let paid = before - (2 << 8) + FLAT + if select_early { 0 } else { NATURAL };
        assert!(game.clients[0].unit.unwrap().hitpoints > 50 << 8);
        assert_eq!(game.clients[0].unit.unwrap().mana, paid);
        area.select_skill(0, 0, true);
        area.game_loop(&mut game).unwrap();
        assert_eq!(game.clients[0].unit.unwrap().mana, paid + FLAT);
        area.select_skill(0, 0, false);
        area.game_loop(&mut game).unwrap();
        assert_eq!(game.clients[0].unit.unwrap().mana, paid + 2 * FLAT + NATURAL);
    }
}

fn blood_mana_area(class: i32, skill: i32) -> (Area, UnitId) {
    let (mut area, caster) = charge_area(class, &[(skill, 1)]);
    let curse = &shared().rules.skills[310];
    assert_eq!((curse.auratargetstate, curse.param[4]), (114, 40));
    area.st.units[0].set(stat::MAXHP, 100 << 8);
    area.st.units[0].set(stat::HITPOINTS, 50 << 8);
    area.with_ctx(|ctx| {
        ctx.set_state_with_expiry(crate::monster::hit::StateArgs {
            unit: caster,
            target: 0,
            skill: 310,
            skill_level: 1,
            duration_frames: 100,
            stat: u32::MAX,
            skill_calc: 0,
            state: 114,
        });
        assert!(ctx.u(0).state(114));
    });
    (area, caster)
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn blood_mana_fire_bolt_checks_mana_at_start_and_life_at_payment() {
    const COST: i32 = 640;
    const LIMIT: i32 = 40 << 8;
    for (life, remaining, cursed) in [
        (LIMIT + COST, LIMIT, true),
        (LIMIT + COST - 1, LIMIT - 1, false),
        (COST, 0, false),
        (COST - 1, 1 << 8, false),
    ] {
        let (mut area, target) = blood_mana_area(1, FIRE_BOLT);
        area.with_ctx(|ctx| {
            ctx.um(0).target = Some(target);
            ctx.um(0).set(cstat::MANA, COST - 1);
            assert_eq!(ctx.can_use_skill(0, FIRE_BOLT), CANUSE_OK);
            assert!(!ctx.srv_start_skill(0, FIRE_BOLT));
            ctx.um(0).set(cstat::MANA, COST);
            assert!(ctx.srv_start_skill(0, FIRE_BOLT));
            assert_eq!(ctx.u(0).stat(stat::HITPOINTS), 50 << 8);
            // A hit can lower life between the start and the missile marker.
            ctx.um(0).set(stat::HITPOINTS, life);
            ctx.spawn_missile_function(0, FIRE_BOLT);
            assert_eq!(ctx.u(0).stat(stat::HITPOINTS), remaining);
            assert_eq!(ctx.u(0).stat(cstat::MANA), COST);
            assert_eq!(ctx.u(0).state(114), cursed);
            assert_eq!(ctx.u(0).states.by_state(114).is_some(), cursed);
            if remaining == LIMIT - 1 {
                ctx.calculate_mana_use(0, FIRE_BOLT, 1);
                assert_eq!(ctx.u(0).stat(cstat::MANA), 0);
                assert_eq!(ctx.u(0).stat(stat::HITPOINTS), remaining);
            }
        });
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn blood_mana_jab_start_cost_survives_player_sync() {
    const JAB: i32 = 10;
    let (mut area, target) = blood_mana_area(0, JAB);
    let mut game = Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() };
    let vitals = game.clients[0].unit.as_mut().unwrap();
    vitals.max_life = 100 << 8;
    vitals.hitpoints = 41 << 8;
    area.sync_players_in(&game);
    area.st.units[0].target = Some(target);
    assert!(area.with_ctx(|ctx| ctx.srv_start_skill(0, JAB)));
    area.write_back_command_costs(&mut game, 0);
    area.sync_players_in(&game);
    assert_eq!(area.st.units[0].stat(stat::HITPOINTS), 39 << 8);
    assert_eq!(area.st.units[0].stat(cstat::MANA), 2 << 8);
    assert!(!area.st.units[0].state(114));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn blood_mana_prayer_distinguishes_healing_and_periodic_cast_costs() {
    const PRAYER: i32 = 99;
    let (mut area, _) = blood_mana_area(3, PRAYER);
    area.st.combat.right_skill.insert(0, PRAYER);
    area.with_ctx(|ctx| {
        // Insufficient mana suppresses healing. The periodic cast still costs one HP.
        ctx.um(0).set(cstat::MANA, 255);
        ctx.periodic_skills_callback(0, -1, 0);
        assert_eq!(ctx.u(0).stat(stat::HITPOINTS), 49 << 8);
        assert_eq!(ctx.u(0).stat(cstat::MANA), 255);
        assert!(!ctx.u(0).state(aura::STATE_NOMANAREGEN));
        // Healing caps at 100 HP, then Prayer and the cast each cost one HP.
        ctx.um(0).set(stat::HITPOINTS, 99 << 8);
        ctx.um(0).set(cstat::MANA, 256);
        ctx.periodic_skills_callback(0, -1, 0);
        assert_eq!(ctx.u(0).stat(stat::HITPOINTS), 98 << 8);
        assert_eq!(ctx.u(0).stat(cstat::MANA), 256);
        assert!(ctx.u(0).state(aura::STATE_NOMANAREGEN));
        assert!(ctx.u(0).state(114));
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn blood_mana_charged_fire_bolt_spends_only_a_charge() {
    let (mut area, _) = blood_mana_area(1, FIRE_BOLT);
    area.st.loot = Some(Loot::new(loot_data(), LOOT_SEED));
    let wand = charge_wand(&mut area, 1, CHARGE_VALUE);
    area.st.combat.current_skill.insert(0, FIRE_BOLT);
    area.st.combat.current_owner.insert(0, (FIRE_BOLT, wand));
    area.st.units[0].set(cstat::MANA, 0);
    area.with_ctx(|ctx| {
        assert!(ctx.srv_start_skill(0, FIRE_BOLT));
        ctx.calculate_mana_use(0, FIRE_BOLT, CHARGE_LEVEL);
    });
    assert_eq!(wand_value(&mut area, wand), CHARGE_VALUE - 1);
    assert_eq!(area.st.units[0].stat(stat::HITPOINTS), 50 << 8);
    assert_eq!(area.st.units[0].stat(cstat::MANA), 0);
    assert!(area.st.units[0].state(114));
}

fn charge_wand_skill(area: &mut Area, class: i32, skill_id: i32, level: i32, max_charges: i32, charges: i32) -> (u32, u32) {
    let layer = ((skill_id as u32) << 6) | (level as u32 & 0x3F);
    let value = ((max_charges & 0xFF) << 8) | (charges & 0xFF);
    let loot = area.st.loot.as_mut().unwrap();
    let guid = carry(loot, b"wnd ", equipped(4));
    let wand = loot.inventory(0).items.iter_mut().find(|i| i.guid == guid).unwrap();
    wand.mods.push(ModList { state: 0, flags: 0x40, stats: vec![((STAT_ITEM_CHARGED_SKILL << 16) | layer, value)] });
    area.st.combat.player_anim = Some(player_anim());
    area.st.combat.arms.insert(0, ctables::arms(&player_anim().0, class, None, None));
    item_bridge::sync_arms(&mut area.st, 0);
    (guid, layer)
}

fn use_mana_on_do_area() -> (Area, SkillRow) {
    let (mut area, _) = loot_area(&[]);
    area.st.rules.states = super::sorc::installed_states().clone();
    area.st.units[0].class = 6;
    area.st.units[0].class_id = 6;
    let target = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == ZOMBIE_GUID).unwrap().id;
    area.st.units[0].room = area.st.units[target as usize].room;
    area.st.units[0].target = Some(target);
    area.st.frame = 12;
    let row = area.with_ctx(|ctx| ctx.skill_row(BLADE_FURY));
    assert!(row.use_mana_on_do(), "Blade Fury must set usemanaondo");
    assert!(super::super::skills::mana_cost(&row, 1) > 0, "Blade Fury must have a positive mana cost");
    (area, row)
}

fn launch_count(area: &Area, missile: usize) -> usize {
    area.st.combat.events.iter().filter(|e| matches!(e, MissileEvent::Launch { owner: 0, missile: m, .. } if *m == missile)).count()
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn use_mana_on_do_charged_skill_casts_at_zero_mana_and_spends_charge() {
    let (mut area, row) = use_mana_on_do_area();
    let (wand, layer) = charge_wand_skill(&mut area, 6, BLADE_FURY, 1, 5, 2);
    area.st.combat.current_skill.insert(0, BLADE_FURY);
    area.st.combat.current_owner.insert(0, (BLADE_FURY, wand));
    area.st.units[0].set(cstat::MANA, 0);

    area.with_ctx(|ctx| {
        assert!(ctx.check_mana_for_cast(0, BLADE_FURY, &row, 1));
        ctx.spawn_missile_function_at(0, BLADE_FURY, 1);
    });

    assert_eq!(launch_count(&area, row.srvmissile[1] as usize), 1);
    let remaining = area.st.loot.as_mut().unwrap().inventory(0).items.iter().find(|i| i.guid == wand).unwrap().mods.last().unwrap().get(STAT_ITEM_CHARGED_SKILL, layer);
    assert_eq!(remaining, (5 << 8) | 1);
    assert_eq!(area.st.units[0].stat(cstat::MANA), 0);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn use_mana_on_do_charged_skill_with_zero_charges_is_rejected() {
    let (mut area, row) = use_mana_on_do_area();
    let (wand, _) = charge_wand_skill(&mut area, 6, BLADE_FURY, 1, 5, 0);
    area.st.combat.current_skill.insert(0, BLADE_FURY);
    area.st.combat.current_owner.insert(0, (BLADE_FURY, wand));

    for mana in [0, 50_000] {
        area.st.units[0].set(cstat::MANA, mana);
        area.with_ctx(|ctx| {
            assert!(!ctx.check_mana_for_cast(0, BLADE_FURY, &row, 1), "mana={mana}");
            assert!(!ctx.srv_start_skill(0, BLADE_FURY), "mana={mana}");
            ctx.spawn_missile_function_at(0, BLADE_FURY, 1);
        });
        assert_eq!(launch_count(&area, row.srvmissile[1] as usize), 0, "mana={mana}");
        assert_eq!(area.st.units[0].stat(cstat::MANA), mana);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn use_mana_on_do_native_skill_rejects_insufficient_mana_at_action_frame() {
    let (mut area, row) = use_mana_on_do_area();
    area.st.combat.skill_levels.insert(0, [(BLADE_FURY, 1)].into());
    area.st.combat.current_skill.insert(0, BLADE_FURY);
    let cost = super::super::skills::mana_cost(&row, 1);

    area.st.units[0].set(cstat::MANA, cost - 1);
    area.with_ctx(|ctx| {
        assert!(!ctx.check_mana_for_cast(0, BLADE_FURY, &row, 1));
        assert!(!ctx.check_mana_for_cast(0, BLADE_FURY, &row, 0));
        assert!(!ctx.srv_start_skill(0, BLADE_FURY));
        ctx.spawn_missile_function_at(0, BLADE_FURY, 1);
    });
    assert_eq!(launch_count(&area, row.srvmissile[1] as usize), 0);
    assert_eq!(area.st.units[0].stat(cstat::MANA), cost - 1);

    area.st.units[0].set(cstat::MANA, cost);
    area.with_ctx(|ctx| {
        assert!(ctx.check_mana_for_cast(0, BLADE_FURY, &row, 1));
        assert!(ctx.check_mana_for_cast(0, BLADE_FURY, &row, 0));
        ctx.spawn_missile_function_at(0, BLADE_FURY, 1);
    });
    assert_eq!(launch_count(&area, row.srvmissile[1] as usize), 1);
    assert_eq!(area.st.units[0].stat(cstat::MANA), 0);
}

/// Item skills ignore all-skills bonuses. Spending the final charge removes the skill and resets
/// the hand to Attack. Clamp excess charges to the maximum and leave zero-maximum entries
/// unchanged.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn item_charge_arithmetic() {
    let mut fails = Vec::new();
    let (mut area, _) = loot_area(&[]);
    area.st.units[0].class = 1;
    let wand = charge_wand(&mut area, 1, CHARGE_VALUE);
    let nodes = item_charges::charged_skills(&area.st, 0);
    let want = vec![ChargedSkill { owner: wand, skill: FIRE_BOLT, level: CHARGE_LEVEL, charges: 2, layer: CHARGE_LAYER as u16 }];
    if nodes != want {
        fails.push(format!("nodes {nodes:?} want {want:?}"));
    }
    let level = item_charges::charged_level(&area.st, 0, FIRE_BOLT, wand);
    if level != Some(CHARGE_LEVEL) {
        fails.push(format!("charged level {level:?} want Some(3)"));
    }
    if !item_charges::charges_remaining(&area.st, 0, &want[0]) {
        fails.push("charges remaining with 2 charges".into());
    }
    let stale = ChargedSkill { owner: 0xDEAD, ..want[0] };
    if !item_charges::charges_remaining(&area.st, 0, &stale) {
        fails.push("charges remaining without the owner item is 1".into());
    }
    // The left hand holds the node.
    {
        let inv = area.st.loot.as_mut().unwrap().inventory(0);
        inv.hands.left = crate::item::skill_select::Hand { skill: FIRE_BOLT, owner: wand };
    }
    area.st.combat.left_skill.insert(0, FIRE_BOLT);
    for (value_w, last) in [((5 << 8) | 1, false), (5 << 8, true)] {
        area.st.combat.direct.clear();
        area.with_ctx(|ctx| ctx.use_charged_skill_charge(0, FIRE_BOLT, wand));
        let value = wand_value(&mut area, wand);
        if value != value_w {
            fails.push(format!("value {value:#x} want {value_w:#x}"));
        }
        let sent: Vec<Vec<u8>> = area.st.combat.direct.iter().map(|(_, p)| p.clone()).collect();
        let packet = update_item_stats(wand, true, STAT_ITEM_CHARGED_SKILL, value_w as u32, CHARGE_LAYER as u16);
        if sent != [packet] {
            fails.push(format!("value {value_w:#x}: sent {sent:02x?}"));
        }
        let left = area.st.loot.as_mut().unwrap().inventory(0).hands.left;
        let reset = left == crate::item::skill_select::Hand::default() && area.st.combat.left_skill.get(&0) == Some(&skill::ATTACK);
        if reset != last {
            fails.push(format!("value {value_w:#x}: left hand {left:?} / {:?}", area.st.combat.left_skill.get(&0)));
        }
    }
    if !item_charges::charged_skills(&area.st, 0).is_empty() {
        fails.push("a node with 0 charges".into());
    }
    if item_charges::charges_remaining(&area.st, 0, &want[0]) {
        fails.push("charges remaining with 0 charges".into());
    }
    // remaining above max, and max 0.
    for (start, value_w, packets_w) in [((2 << 8) | 5, (2 << 8) | 2, 1), (5, 5, 0)] {
        let (mut area, _) = loot_area(&[]);
        area.st.units[0].class = 1;
        let wand = charge_wand(&mut area, 1, start);
        area.st.combat.direct.clear();
        area.with_ctx(|ctx| ctx.use_charged_skill_charge(0, FIRE_BOLT, wand));
        let value = wand_value(&mut area, wand);
        if value != value_w || area.st.combat.direct.len() != packets_w {
            fails.push(format!("start {start:#x}: value {value:#x} want {value_w:#x}, {} packets want {packets_w}", area.st.combat.direct.len()));
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// A charged Fire Bolt uses the selected item node and bypasses mana cost.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn unequipped_charge_item_resets_the_hand() {
    let (mut area, _) = loot_area(&[]);
    area.st.units[0].class = 1;
    area.st.rules.states = super::sorc::installed_states().clone();
    let wand = charge_wand(&mut area, 1, CHARGE_VALUE);
    area.st.units[0].set(cstat::MANA, 0);
    let held = crate::item::skill_select::Hand { skill: FIRE_BOLT, owner: wand };
    area.st.loot.as_mut().unwrap().inventory(0).hands.left = held;
    area.st.combat.left_skill.insert(0, FIRE_BOLT);
    assert_eq!(area.with_ctx(|ctx| ctx.cast_usability(0, FIRE_BOLT)), Ok(FIRE_BOLT));
    let item = area.st.loot.as_mut().unwrap().inventory(0).items.iter_mut().find(|i| i.guid == wand).unwrap();
    item.mode = crate::item::generate::mode::CONTAINER;
    assert_eq!(area.with_ctx(|ctx| ctx.cast_usability(0, FIRE_BOLT)), Ok(skill::ATTACK));
    assert_eq!(area.st.loot.as_mut().unwrap().inventory(0).hands.left, crate::item::skill_select::Hand::default());
    assert_eq!(area.st.combat.left_skill.get(&0), Some(&skill::ATTACK));
    assert!(area.st.combat.direct.is_empty(), "the reset sends nothing");
}

/// Multiple Shot requires a bow and matching ammunition. A sword or empty bow returns code 2.
/// Only skills with `AttackNoMana` fall back to Attack.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn weapon_refusal_with_item_data() {
    let rules = &shared().rules;
    let mut fails = Vec::new();
    let fallback = (rules.skills[MULTIPLE_SHOT as usize].flags >> 24) & 0x10 != 0;
    let refused = if fallback { Ok(skill::ATTACK) } else { Err(CANUSE_WEAPON) };
    let quiver: (&[u8; 4], fn(&mut crate::item::generate::Item)) = (b"aqv ", |i| {
        equipped(5)(i);
        i.set(cstat::QUANTITY, 50);
    });
    for (what, items, want, gate_w) in [
        ("short sword", vec![(b"ssd ", (|i| equipped(4)(i)) as fn(&mut crate::item::generate::Item))], CANUSE_WEAPON, refused),
        ("short bow without arrows", vec![(b"sbw ", |i| equipped(4)(i))], CANUSE_WEAPON, refused),
        ("short bow with arrows", vec![(b"sbw ", |i| equipped(4)(i)), quiver], CANUSE_OK, Ok(MULTIPLE_SHOT)),
    ] {
        let (mut area, _) = loot_area(&items);
        area.st.rules.states = super::sorc::installed_states().clone();
        area.st.combat.skill_levels.insert(0, [(MULTIPLE_SHOT, 1)].into());
        area.st.units[0].set(cstat::MANA, 50_000);
        let got = area.with_ctx(|ctx| ctx.can_use_skill(0, MULTIPLE_SHOT));
        if got != want {
            fails.push(format!("{what}: code {got} want {want}"));
        }
        let gate = area.with_ctx(|ctx| ctx.cast_usability(0, MULTIPLE_SHOT));
        if gate != gate_w {
            fails.push(format!("{what}: gate {gate:?} want {gate_w:?}"));
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

#[derive(Clone, Copy)]
enum Step {
    /// 0x3C left skill with an owner (-1 for an own skill), then 3 frames.
    Select(i32, u32),
    /// 0x05 at a point, then `gap` frames.
    At(i32, i32, u32),
}

#[derive(Clone)]
struct ChargeCase {
    class: u8,
    mana: i32,
    max_mana: i32,
    levels: Vec<(i32, i32)>,
    steps: Vec<Step>,
    frames: u32,
    zombie: (i32, i32),
    hp: i16,
    /// The charged wand of [`charge_wand`] on the right arm (loot tables in the area).
    wand: bool,
    /// Start the zombie with just-hit protection.
    just_hit: bool,
    /// The War Cry missile's `NextHit` cleared (the control).
    next_hit_off: bool,
}

struct ChargeRun {
    own: Vec<Vec<u8>>,
    observer: Vec<Vec<u8>>,
    report: EncounterReport,
}

fn run_charge_case(case: ChargeCase) -> ChargeRun {
    let mut config = encounter(0xFFFF, 0xFFFF, 0, case.hp, None);
    config.rules.states = super::sorc::installed_states().clone();
    super::pal_tests::apply_installed_zombie_flags(&mut config.rules.class);
    config.rules.class.flags2 |= 1 << 9;
    config.frames = case.frames;
    config.spawns[0].x = case.zombie.0;
    config.spawns[0].y = case.zombie.1;
    if case.wand {
        config.loot = Some(LootConfig { data: loot_data(), forced_seed: LOOT_SEED, ground: Vec::new(), carried: Vec::new() });
    }
    let client = &mut config.clients[0].client;
    client.class = case.class;
    client.char_name = b"Caster".to_vec();
    let unit = client.unit.as_mut().unwrap();
    unit.mana = case.mana;
    unit.max_mana = case.max_mana;
    unit.hitpoints = 500 << 8;
    unit.max_life = 500 << 8;
    unit.charstats_mana_regen = Some(SORCERESS_MANA_REGEN);
    let mut script = logon(case.class, b"Caster");
    config.commands = Vec::new();
    let mut frame = 90;
    for step in &case.steps {
        match *step {
            Step::Select(skill_id, owner) => {
                config.commands.push((frame, Command::SelectSkill { client: 0 }));
                script.push(0x3C);
                script.extend((skill_id as u16).to_le_bytes());
                script.extend(0x8000u16.to_le_bytes());
                script.extend(owner.to_le_bytes());
                frame += 3;
            }
            Step::At(x, y, gap) => {
                config.commands.push((frame, Command::LeftSkillOnLocation { client: 0 }));
                script.push(0x05);
                script.extend((x as u16).to_le_bytes());
                script.extend((y as u16).to_le_bytes());
                frame += gap;
            }
        }
    }
    let levels: BTreeMap<i32, i32> = case.levels.iter().copied().collect();
    let class = i32::from(case.class);
    let (wand, just_hit, next_hit_off) = (case.wand, case.just_hit, case.next_hit_off);
    let (own, observer, report) = serve_script(config, script, move |area| {
        let i = shared();
        let mut rules = i.rules.clone();
        if next_hit_off {
            let missile = rules.skills[WAR_CRY as usize].srvmissile[1] as usize;
            rules.missiles[missile].next_hit = false;
        }
        area.st.combat.rules = Some(rules);
        area.st.combat.arms.insert(0, ctables::arms(&i.anim, class, None, None));
        area.st.combat.game_seed = crate::seed::streams::GameStream::new(Seed::from_words(0, 7));
        area.st.combat.skill_levels.insert(0, levels);
        if wand {
            charge_wand(area, class, CHARGE_VALUE);
        }
        if just_hit {
            let z = area.st.units.iter().position(|u| u.kind == UNIT_MONSTER && u.guid == ZOMBIE_GUID).unwrap();
            let st = &mut area.st;
            st.units[z].states.set(&st.rules.states, crate::monster::live::combat::STATE_JUSTHIT, true);
        }
    });
    ChargeRun { own: packets(&own), observer: packets(&observer), report }
}

/// The caster's 0x4C / 0x4D of `skill_id`: the level byte of each.
fn cast_levels(stream: &[Vec<u8>], skill_id: u16) -> Vec<u8> {
    stream
        .iter()
        .filter(|p| matches!(p[0], 0x4C | 0x4D) && p.len() >= 11 && p[2..6] == ARCHER_GUID.to_le_bytes() && p[6..8] == skill_id.to_le_bytes())
        .map(|p| if p[0] == 0x4D { p[10] } else { p[8] })
        .collect()
}

fn can_use(run: &ChargeRun) -> Vec<(i32, i32, i32)> {
    run.report.druid.iter().filter_map(|e| if let DruidEvent::CanUse { skill, code, used, .. } = *e { Some((skill, code, used)) } else { None }).collect()
}

fn zombie_hits(run: &ChargeRun) -> Vec<u32> {
    run.report.events.iter().filter_map(|e| if let Event::Hit { frame, attacker: 0, victim, .. } = *e { (victim != 0).then_some(frame) } else { None }).collect()
}

/// Batch charged item and skill checks over TCP with an observing client.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn charge_regen_tcp_cases() {
    let rules = &shared().rules;
    let mut fails: Vec<String> = Vec::new();
    let mut check = |what: String, ok: bool, run: &ChargeRun| {
        if !ok {
            let unported: Vec<&str> = run.report.events.iter().filter_map(|e| if let Event::Unported { what, .. } = e { Some(*what) } else { None }).collect();
            fails.push(format!("{what}\n  can use {:?}\n  launches {:?}\n  unported {unported:?}", can_use(run), launches(&run.report).iter().take(20).collect::<Vec<_>>()));
        }
    };
    let base = ChargeCase {
        class: 1,
        mana: 0,
        max_mana: 0,
        levels: vec![],
        steps: vec![],
        frames: 200,
        zombie: (110, 100),
        hp: 2000,
        wand: false,
        just_hit: false,
        next_hit_off: false,
    };

    // Item charges.
    let wand = {
        let mut probe = Loot::new(loot_data(), LOOT_SEED);
        carry(&mut probe, b"wnd ", |_| {})
    };
    let run = run_charge_case(ChargeCase { wand: true, steps: vec![Step::Select(FIRE_BOLT, wand), Step::At(106, 100, 25), Step::At(106, 100, 25), Step::At(106, 100, 25)], ..base.clone() });
    let own_levels = cast_levels(&run.own, FIRE_BOLT as u16);
    let seen_levels = cast_levels(&run.observer, FIRE_BOLT as u16);
    // The caster does not receive its own mode message.
    check(format!("charges: Fire Bolt casts own {own_levels:?} want [], observer {seen_levels:?} want [3, 3]"), own_levels.is_empty() && seen_levels == [3, 3], &run);
    let used = can_use(&run);
    check(
        format!("charges: CanUse {used:?} want two Fire Bolt 0 then Attack"),
        used.len() == 3 && used[..2] == [(FIRE_BOLT, CANUSE_OK, FIRE_BOLT); 2] && used[2].0 == skill::ATTACK,
        &run,
    );
    let updates = |stream: &[Vec<u8>]| -> Vec<u32> {
        [(5u32 << 8) | 1, 5 << 8]
            .into_iter()
            .filter(|&v| {
                let d = update_item_stats(wand, true, STAT_ITEM_CHARGED_SKILL, v, CHARGE_LAYER as u16);
                stream.iter().filter(|p| p[..] == d[..usize::from(d[1])]).count() == 1
            })
            .collect()
    };
    check(format!("charges: 0x3E own {:x?} want [501, 500]", updates(&run.own)), updates(&run.own) == [0x501, 0x500], &run);
    let stray = run.own.iter().filter(|p| p[0] == 0x3E).count();
    check(format!("charges: {stray} 0x3E to the caster want 2"), stray == 2, &run);
    check("charges: no 0x3E to the observer".into(), !run.observer.iter().any(|p| p[0] == 0x3E), &run);
    check(format!("charges: final mana {:?}", run.report.final_mana), run.report.final_mana.first() == Some(&0), &run);
    let bolts = launches(&run.report).iter().filter(|l| l.1 == rules.skills[FIRE_BOLT as usize].srvmissile[0] as usize).count();
    check(format!("charges: {bolts} Fire Bolt missiles want 2"), bolts == 2, &run);

    // Warmth regen over the same frames.
    let start = 10 << 8;
    let regen = |level: i32| {
        let levels = if level > 0 { vec![(WARMTH, level)] } else { vec![] };
        let run = run_charge_case(ChargeCase { mana: start, max_mana: 200 << 8, levels, frames: 120, ..base.clone() });
        let end = run.report.final_mana.first().copied().unwrap_or(0);
        (end, run)
    };
    let (control, run0) = regen(0);
    let gained = control - start;
    check(format!("Warmth: control gained {gained}, not a multiple of 17"), gained > 0 && gained % 17 == 0, &run0);
    let n = gained / 17;
    for (level, rate) in [(1, 22), (5, 30)] {
        let (end, run) = regen(level);
        check(format!("Warmth L{level}: final mana {end} want {} ({n} frames x {rate})", start + rate * n), end == start + rate * n, &run);
    }

    // NextHit: War Cry next to the zombie.
    let cry = ChargeCase { class: 4, mana: 500 << 8, max_mana: 500 << 8, levels: vec![(WAR_CRY, 1)], steps: vec![Step::Select(WAR_CRY, u32::MAX), Step::At(100, 100, 40), Step::At(100, 100, 40)], frames: 260, zombie: (103, 100), ..base.clone() };
    let missile = rules.skills[WAR_CRY as usize].srvmissile[1] as usize;
    let delay = rules.missiles[missile].next_delay;
    let ring = |run: &ChargeRun| launches(&run.report).iter().filter(|l| l.1 == missile).count();
    let run = run_charge_case(cry.clone());
    let hits = zombie_hits(&run);
    check(format!("War Cry: {} ring missiles, zombie hits {hits:?} want one per cast (NextDelay {delay})", ring(&run)), ring(&run) > 2 && hits.len() == 2, &run);
    let run = run_charge_case(ChargeCase { just_hit: true, ..cry.clone() });
    let hits = zombie_hits(&run);
    check(format!("War Cry under STATE_justhit: zombie hits {hits:?} want none"), ring(&run) > 2 && hits.is_empty(), &run);
    let run = run_charge_case(ChargeCase { next_hit_off: true, ..cry });
    let hits = zombie_hits(&run);
    check(format!("War Cry without NextHit (control): zombie hits {hits:?} want more than 2"), hits.len() > 2, &run);

    assert!(fails.is_empty(), "{}", fails.join("\n\n"));
}

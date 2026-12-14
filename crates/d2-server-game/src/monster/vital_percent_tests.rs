//! Regression tests for percentage vital modifiers on state lists (Battle Orders, Oak Sage,
//! Werewolf/Werebear, passives) and their interaction with equipment and current vital rescaling.

use super::*;
use super::sorc::installed_states;
use crate::monster::ai::UNIT_MONSTER;
use crate::monster::hit::apply_percent;
use crate::monster::live::TimerFamily;
use crate::monster::states::StatList;

const SKILL_BATTLE_ORDERS: i32 = 149;
const SKILL_WEREWOLF: i32 = 223;
const SKILL_OAK_SAGE: i32 = 226;
const SKILL_WEREBEAR: i32 = 228;
const SKILL_OAK_SAGE_AURA: i32 = 298;

fn expected_scaled(value: i32, old_max: i32, new_max: i32) -> i32 {
    let scaled = (new_max as f32 / old_max.max(0x100) as f32 * value as f32) as i32;
    scaled.max(1).min(new_max)
}

/// Percentage vital modifiers from state lists apply to players and monsters alike, stack
/// additively with equipment percentages over direct (base + flat item) maxima, and keep
/// independent stamina percentage stats truncated separately.
#[test]
fn state_vital_percent_stacks_without_double_counting_equipment() {
    let mut area = area_with_zombie();
    let player = &mut area.st.units[0];
    player.set(stat::MAXHP, 100 << 8);
    player.set(stat::HITPOINTS, 60 << 8);
    player.set(cstat::MAXMANA, 80 << 8);
    player.set(cstat::MANA, 40 << 8);
    player.set(cstat::MAXSTAMINA, 100 << 8);
    player.set(cstat::STAMINA, 50 << 8);

    // Simulate equipment with +20 flat life, +10% max life, +10 vitality life (outside %),
    // +20 flat mana, +15% max mana, +5 energy mana (outside %), and +20 flat stamina.
    let eq_life_pct = apply_percent(120 << 8, 10, 100);
    let eq_mana_pct = apply_percent(100 << 8, 15, 100);
    player.flat_item_life = 20 << 8;
    player.flat_item_mana = 20 << 8;
    player.flat_item_stamina = 20 << 8;
    player.item_stats.insert(stat::MAXHP << 16, (20 << 8) + (10 << 8) + eq_life_pct);
    player.item_stats.insert(stat::ITEM_MAXHP_PERCENT << 16, 10);
    player.item_stats.insert(cstat::MAXMANA << 16, (20 << 8) + (5 << 8) + eq_mana_pct);
    player.item_stats.insert(stat::ITEM_MAXMANA_PERCENT << 16, 15);
    player.item_stats.insert(cstat::MAXSTAMINA << 16, 20 << 8);

    let base_eq_hp = (100 << 8) + (20 << 8) + (10 << 8) + eq_life_pct;
    let base_eq_mana = (80 << 8) + (20 << 8) + (5 << 8) + eq_mana_pct;
    let base_eq_stam = 120 << 8;
    assert_eq!(player.stat(stat::MAXHP), base_eq_hp);
    assert_eq!(player.stat(cstat::MAXMANA), base_eq_mana);
    assert_eq!(player.stat(cstat::MAXSTAMINA), base_eq_stam);

    // Attach two state lists contributing to life/mana/stamina percentages plus a passive stamina list.
    let mut bo = StatList::new(2, 500, 0, player.guid);
    bo.state = 32;
    bo.set_stat(stat::ITEM_MAXHP_PERCENT, 35, 0);
    bo.set_stat(stat::ITEM_MAXMANA_PERCENT, 35, 0);
    bo.set_stat(stat::SKILL_STAMINAPERCENT, 35, 0);
    player.states.attach(bo);

    let mut oak = StatList::new(2, 500, 0, player.guid);
    oak.state = 149;
    oak.set_stat(stat::ITEM_MAXHP_PERCENT, 30, 0);
    player.states.attach(oak);

    let mut passive = StatList::new(0, 0, 0, player.guid);
    passive.state = 150;
    passive.set_stat(stat::SKILL_PASSIVE_STAMINAPERCENT, 30, 0);
    player.states.attach(passive);

    let want_hp = (120 << 8) + (10 << 8) + apply_percent(120 << 8, 10 + 35 + 30, 100);
    let want_mana = (100 << 8) + (5 << 8) + apply_percent(100 << 8, 15 + 35, 100);
    let want_stam = (120 << 8) + apply_percent(120 << 8, 35, 100) + apply_percent(120 << 8, 30, 100);
    assert_eq!(player.stat(stat::MAXHP), want_hp);
    assert_eq!(player.stat(cstat::MAXMANA), want_mana);
    assert_eq!(player.stat(cstat::MAXSTAMINA), want_stam);

    area.st.reconcile_state_vitals(0);
    let player = &area.st.units[0];
    assert_eq!(player.stat(stat::HITPOINTS), expected_scaled(60 << 8, base_eq_hp, want_hp));
    assert_eq!(player.stat(cstat::MANA), expected_scaled(40 << 8, base_eq_mana, want_mana));
    assert_eq!(player.stat(cstat::STAMINA), expected_scaled(50 << 8, base_eq_stam, want_stam));
}

/// Battle Orders increases MAXHP, MAXMANA and MAXSTAMINA, proportionally rescales current
/// vitals on initial application, higher-level refresh and expiry, and preserves base maxima
/// across client vital syncs.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn battle_orders_scales_and_rescales_all_three_vitals_on_apply_upgrade_and_expiry() {
    let mut area = area_with_zombie();
    area.st.combat.rules = Some(shared().rules.clone());
    area.st.rules.states = installed_states().clone();
    let mut game = Game { clients: vec![placed_archer()], ..Default::default() };

    let base_hp = 100 << 8;
    let base_mana = 60 << 8;
    let base_stam = 102 << 8;
    let init_hp = 60 << 8;
    let init_mana = 30 << 8;
    let init_stam = 66 << 8;
    {
        let u = &mut area.st.units[0];
        u.set(stat::MAXHP, base_hp);
        u.set(stat::HITPOINTS, init_hp);
        u.set(cstat::MAXMANA, base_mana);
        u.set(cstat::MANA, init_mana);
        u.set(cstat::MAXSTAMINA, base_stam);
        u.set(cstat::STAMINA, init_stam);
    }

    // Apply Battle Orders level 1 (+35% life, mana and stamina).
    area.with_ctx(|ctx| ctx.apply_war_cry_buff(0, 0, SKILL_BATTLE_ORDERS, 1));
    let bo_state = shared().rules.skills[SKILL_BATTLE_ORDERS as usize].aurastate as u32;
    assert!(area.st.units[0].state(bo_state));
    let pct1 = area.st.units[0].stat(stat::ITEM_MAXHP_PERCENT);
    assert_eq!(pct1, 35, "Battle Orders level 1 grants +35%");
    assert_eq!(area.st.units[0].stat(stat::ITEM_MAXMANA_PERCENT), 35);
    assert_eq!(area.st.units[0].stat(stat::SKILL_STAMINAPERCENT), 35);

    let max_hp_1 = base_hp + apply_percent(base_hp, pct1, 100);
    let max_mana_1 = base_mana + apply_percent(base_mana, pct1, 100);
    let max_stam_1 = base_stam + apply_percent(base_stam, pct1, 100);
    let hp_1 = expected_scaled(init_hp, base_hp, max_hp_1);
    let mana_1 = expected_scaled(init_mana, base_mana, max_mana_1);
    let stam_1 = expected_scaled(init_stam, base_stam, max_stam_1);
    assert_eq!((area.st.units[0].stat(stat::MAXHP), area.st.units[0].stat(stat::HITPOINTS)), (max_hp_1, hp_1));
    assert_eq!((area.st.units[0].stat(cstat::MAXMANA), area.st.units[0].stat(cstat::MANA)), (max_mana_1, mana_1));
    assert_eq!((area.st.units[0].stat(cstat::MAXSTAMINA), area.st.units[0].stat(cstat::STAMINA)), (max_stam_1, stam_1));

    // Sync out to client vitals and back in: base maxima must stay exact without drift.
    area.sync_players_out(&mut game);
    let v = game.clients[0].unit.as_ref().unwrap();
    assert_eq!((v.max_life, v.hitpoints), (max_hp_1, hp_1));
    assert_eq!((v.max_mana, v.mana), (max_mana_1, mana_1));
    assert_eq!((v.max_stamina, v.stamina), (max_stam_1, stam_1));
    area.sync_players_in(&game);
    assert_eq!(area.st.units[0].base_stats()[&stat::MAXHP], base_hp);
    assert_eq!(area.st.units[0].base_stats()[&cstat::MAXMANA], base_mana);
    assert_eq!(area.st.units[0].base_stats()[&cstat::MAXSTAMINA], base_stam);

    // Refresh Battle Orders at level 10 (+62%): current vitals rescale from lvl-1 maxima to lvl-10 maxima.
    area.with_ctx(|ctx| ctx.apply_war_cry_buff(0, 0, SKILL_BATTLE_ORDERS, 10));
    let pct10 = area.st.units[0].stat(stat::ITEM_MAXHP_PERCENT);
    assert_eq!(pct10, 62, "Battle Orders level 10 grants +62%");
    let max_hp_10 = base_hp + apply_percent(base_hp, pct10, 100);
    let max_mana_10 = base_mana + apply_percent(base_mana, pct10, 100);
    let max_stam_10 = base_stam + apply_percent(base_stam, pct10, 100);
    let hp_10 = expected_scaled(hp_1, max_hp_1, max_hp_10);
    let mana_10 = expected_scaled(mana_1, max_mana_1, max_mana_10);
    let stam_10 = expected_scaled(stam_1, max_stam_1, max_stam_10);
    assert_eq!((area.st.units[0].stat(stat::MAXHP), area.st.units[0].stat(stat::HITPOINTS)), (max_hp_10, hp_10));
    assert_eq!((area.st.units[0].stat(cstat::MAXMANA), area.st.units[0].stat(cstat::MANA)), (max_mana_10, mana_10));
    assert_eq!((area.st.units[0].stat(cstat::MAXSTAMINA), area.st.units[0].stat(cstat::STAMINA)), (max_stam_10, stam_10));

    // Expire Battle Orders via its scheduled player timer: maxima return to base and vitals rescale down.
    let timeout = {
        let states = &area.st.units[0].states;
        states.lists[states.by_state(bo_state).unwrap()].timeout as u32
    };
    area.st.frame = timeout;
    area.dispatch_timer_families(area.st.frame as i32, &[TimerFamily::Player]);
    assert!(!area.st.units[0].state(bo_state));
    assert_eq!(
        (area.st.units[0].stat(stat::MAXHP), area.st.units[0].stat(stat::HITPOINTS)),
        (base_hp, expected_scaled(hp_10, max_hp_10, base_hp))
    );
    assert_eq!(
        (area.st.units[0].stat(cstat::MAXMANA), area.st.units[0].stat(cstat::MANA)),
        (base_mana, expected_scaled(mana_10, max_mana_10, base_mana))
    );
    assert_eq!(
        (area.st.units[0].stat(cstat::MAXSTAMINA), area.st.units[0].stat(cstat::STAMINA)),
        (base_stam, expected_scaled(stam_10, max_stam_10, base_stam))
    );
}

/// Oak Sage aura scales MAXHP and rescales HITPOINTS on both the owning player and an allied
/// hireling/pet, updates monster life regeneration proportionally, and restores both cleanly on
/// aura expiry.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn oak_sage_aura_scales_player_and_allied_pet_and_expires_cleanly() {
    let rules = &shared().rules;
    let (mut area, ids) = super::summon_tests::class_area(5, &[(SKILL_OAK_SAGE, 5)], 2000, &[(100, 100), (101, 100)]);
    let sage = ids[0];
    let ally_pet = ids[1];
    area.st.units[0].pos = (100, 100);
    area.st.units[0].room = area.st.units[sage as usize].room;
    area.st.rules.class.damage_regen = 4;

    let player_base_hp = 200 << 8;
    let player_init_hp = 120 << 8;
    area.st.units[0].set(stat::MAXHP, player_base_hp);
    area.st.units[0].set(stat::HITPOINTS, player_init_hp);

    let pet_base_hp = 400 << 8;
    let pet_init_hp = 240 << 8;
    area.st.units[ally_pet as usize].set(stat::MAXHP, pet_base_hp);
    area.st.units[ally_pet as usize].set(stat::HITPOINTS, pet_init_hp);
    area.st.units[ally_pet as usize].set(stat::HPREGEN, (pet_base_hp >> 8) * 4 >> 4);
    // Register the second monster as a player-owned pet/hireling ally.
    area.st.combat.druid.pets.insert(ally_pet, 0);

    let oak_row = rules.skills[SKILL_OAK_SAGE as usize];
    area.with_ctx(|ctx| ctx.summon_skills(0, sage, SKILL_OAK_SAGE, 5, &oak_row));
    assert_eq!(area.st.combat.right_skill.get(&sage), Some(&SKILL_OAK_SAGE_AURA));

    // Pulse the Oak Sage aura.
    area.with_ctx(|ctx| ctx.periodic_skills_callback(sage, -1, 0));
    let target_state = rules.skills[SKILL_OAK_SAGE_AURA as usize].auratargetstate as u32;
    assert!(area.st.units[0].state(target_state), "player received Oak Sage aura");
    assert!(area.st.units[ally_pet as usize].state(target_state), "allied pet received Oak Sage aura");

    let pct = area.st.units[0].stat(stat::ITEM_MAXHP_PERCENT);
    assert!(pct > 0, "Oak Sage grants positive ITEM_MAXHP_PERCENT, got {pct}");
    assert_eq!(area.st.units[ally_pet as usize].stat(stat::ITEM_MAXHP_PERCENT), pct);

    let player_buffed_max = player_base_hp + apply_percent(player_base_hp, pct, 100);
    let player_buffed_hp = expected_scaled(player_init_hp, player_base_hp, player_buffed_max);
    assert_eq!((area.st.units[0].stat(stat::MAXHP), area.st.units[0].stat(stat::HITPOINTS)), (player_buffed_max, player_buffed_hp));

    let pet_buffed_max = pet_base_hp + apply_percent(pet_base_hp, pct, 100);
    let pet_buffed_hp = expected_scaled(pet_init_hp, pet_base_hp, pet_buffed_max);
    assert_eq!(
        (area.st.units[ally_pet as usize].stat(stat::MAXHP), area.st.units[ally_pet as usize].stat(stat::HITPOINTS)),
        (pet_buffed_max, pet_buffed_hp)
    );
    assert_eq!(area.st.units[ally_pet as usize].stat(stat::HPREGEN), (pet_buffed_max >> 8) * 4 >> 4);

    // A second identical-level pulse must be a no-op and not distort vitals.
    area.with_ctx(|ctx| ctx.periodic_skills_callback(sage, -1, 0));
    assert_eq!(area.st.units[0].stat(stat::HITPOINTS), player_buffed_hp);
    assert_eq!(area.st.units[ally_pet as usize].stat(stat::HITPOINTS), pet_buffed_hp);

    // Expire the aura on both player and pet.
    let expire_at = {
        let p_states = &area.st.units[0].states;
        p_states.lists[p_states.by_state(target_state).unwrap()].timeout as u32
    };
    area.st.frame = expire_at;
    area.dispatch_timer_families(area.st.frame as i32, &[TimerFamily::Player, TimerFamily::Monster]);
    assert!(!area.st.units[0].state(target_state));
    assert!(!area.st.units[ally_pet as usize].state(target_state));
    assert_eq!(
        (area.st.units[0].stat(stat::MAXHP), area.st.units[0].stat(stat::HITPOINTS)),
        (player_base_hp, expected_scaled(player_buffed_hp, player_buffed_max, player_base_hp))
    );
    assert_eq!(
        (area.st.units[ally_pet as usize].stat(stat::MAXHP), area.st.units[ally_pet as usize].stat(stat::HITPOINTS)),
        (pet_base_hp, expected_scaled(pet_buffed_hp, pet_buffed_max, pet_base_hp))
    );
    assert_eq!(area.st.units[ally_pet as usize].stat(stat::HPREGEN), (pet_base_hp >> 8) * 4 >> 4);
}

/// Stacking Battle Orders, Oak Sage, Werewolf/Werebear shapeshift and equipped %maxhp / %maxmana
/// gear combines all percentages additively over base + flat item vitals without double-counting
/// equipment, keeps vitality/energy bonuses outside the percentage multiplier, and preserves
/// remaining buffs when shapeshift ends.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn battle_orders_oak_sage_shapeshift_and_equipped_gear_stack_without_double_counting() {
    let (mut area, _) = inventory_moves::loot_area(&[(b"cap ", |item| {
        inventory_moves::equipped(1)(item);
        item.set(stat::MAXHP, 20 << 8);
        item.set(stat::ITEM_MAXHP_PERCENT, 10);
        item.set(stat::VITALITY, 5);
        item.set(cstat::MAXMANA, 20 << 8);
        item.set(stat::ITEM_MAXMANA_PERCENT, 15);
        item.set(stat::ENERGY, 4);
        item.set(cstat::MAXSTAMINA, 20 << 8);
    })]);
    area.st.rules.states = installed_states().clone();
    let rules = shared().rules.clone();
    area.st.combat.rules = Some(rules.clone());
    area.st.combat.skill_levels.insert(0, [(SKILL_WEREWOLF, 1), (SKILL_WEREBEAR, 1), (SKILL_OAK_SAGE, 3)].into_iter().collect());

    let z = area.st.units.iter().position(|u| u.kind == UNIT_MONSTER).expect("fixture monster") as UnitId;
    area.st.units[0].pos = area.st.units[z as usize].pos;
    area.st.units[0].room = area.st.units[z as usize].room;

    let base_hp = 100 << 8;
    let base_mana = 80 << 8;
    let base_stam = 100 << 8;
    {
        let u = &mut area.st.units[0];
        u.set(stat::MAXHP, base_hp);
        u.set(cstat::MAXMANA, base_mana);
        u.set(cstat::MAXSTAMINA, base_stam);
    }
    crate::item::stats::sync_player(&mut area.st, 0, 0);

    let eq_max_hp = area.st.units[0].stat(stat::MAXHP);
    let eq_max_mana = area.st.units[0].stat(cstat::MAXMANA);
    let eq_max_stam = area.st.units[0].stat(cstat::MAXSTAMINA);
    let direct_hp = base_hp + (20 << 8);
    let direct_mana = base_mana + (20 << 8);
    let direct_stam = base_stam + (20 << 8);
    // Vitality and energy item contributions sit outside percentage multipliers.
    let vit_life = eq_max_hp - direct_hp - apply_percent(direct_hp, 10, 100);
    let eng_mana = eq_max_mana - direct_mana - apply_percent(direct_mana, 15, 100);
    let vit_stam = eq_max_stam - direct_stam;
    assert!(vit_life > 0 && eng_mana > 0 && vit_stam > 0);

    // Start at full vitals before buffs.
    let (mut cur_hp, mut cur_mana, mut cur_stam) = (eq_max_hp, eq_max_mana, eq_max_stam);
    area.st.units[0].set(stat::HITPOINTS, cur_hp);
    area.st.units[0].set(cstat::MANA, cur_mana);
    area.st.units[0].set(cstat::STAMINA, cur_stam);

    // 1. Apply Battle Orders lvl 1 (+35% hp/mana/stamina).
    area.with_ctx(|ctx| ctx.apply_war_cry_buff(0, 0, SKILL_BATTLE_ORDERS, 1));
    let bo_pct = 35;
    let after_bo_hp = direct_hp + vit_life + apply_percent(direct_hp, 10 + bo_pct, 100);
    let after_bo_mana = direct_mana + eng_mana + apply_percent(direct_mana, 15 + bo_pct, 100);
    let after_bo_stam = direct_stam + vit_stam + apply_percent(direct_stam, bo_pct, 100);
    cur_hp = expected_scaled(cur_hp, eq_max_hp, after_bo_hp);
    cur_mana = expected_scaled(cur_mana, eq_max_mana, after_bo_mana);
    cur_stam = expected_scaled(cur_stam, eq_max_stam, after_bo_stam);
    assert_eq!(area.st.units[0].stat(stat::MAXHP), after_bo_hp);
    assert_eq!(area.st.units[0].stat(stat::HITPOINTS), cur_hp);
    assert_eq!(area.st.units[0].stat(cstat::MAXMANA), after_bo_mana);
    assert_eq!(area.st.units[0].stat(cstat::MANA), cur_mana);
    assert_eq!(area.st.units[0].stat(cstat::MAXSTAMINA), after_bo_stam);
    assert_eq!(area.st.units[0].stat(cstat::STAMINA), cur_stam);

    // 2. Stack Oak Sage aura on top of Battle Orders.
    let oak_row = rules.skills[SKILL_OAK_SAGE as usize];
    area.with_ctx(|ctx| ctx.summon_skills(0, z, SKILL_OAK_SAGE, 3, &oak_row));
    area.with_ctx(|ctx| ctx.periodic_skills_callback(z, -1, 0));
    let oak_state = rules.skills[SKILL_OAK_SAGE_AURA as usize].auratargetstate as u32;
    let oak_idx = area.st.units[0].states.by_state(oak_state).expect("Oak Sage state list");
    let oak_pct = area.st.units[0].states.lists[oak_idx].base(stat::ITEM_MAXHP_PERCENT);
    assert!(oak_pct > 0);
    let after_oak_hp = direct_hp + vit_life + apply_percent(direct_hp, 10 + bo_pct + oak_pct, 100);
    cur_hp = expected_scaled(cur_hp, after_bo_hp, after_oak_hp);
    assert_eq!(area.st.units[0].stat(stat::MAXHP), after_oak_hp);
    assert_eq!(area.st.units[0].stat(stat::HITPOINTS), cur_hp);

    // 3. Stack Werewolf on top of Battle Orders + Oak Sage + gear.
    assert!(area.with_ctx(|ctx| ctx.druid_do(0, SKILL_WEREWOLF, 1)));
    let wolf_idx = area.st.units[0].states.by_state(139).expect("Werewolf state list");
    let wolf_hp_pct = area.st.units[0].states.lists[wolf_idx].base(stat::ITEM_MAXHP_PERCENT);
    let wolf_stam_pct = area.st.units[0].states.lists[wolf_idx].base(stat::SKILL_STAMINAPERCENT);
    assert!(wolf_hp_pct > 0 && wolf_stam_pct > 0);
    let after_wolf_hp = direct_hp + vit_life + apply_percent(direct_hp, 10 + bo_pct + oak_pct + wolf_hp_pct, 100);
    let after_wolf_stam = direct_stam + vit_stam + apply_percent(direct_stam, bo_pct + wolf_stam_pct, 100);
    cur_hp = expected_scaled(cur_hp, after_oak_hp, after_wolf_hp);
    cur_stam = expected_scaled(cur_stam, after_bo_stam, after_wolf_stam);
    assert_eq!(area.st.units[0].stat(stat::MAXHP), after_wolf_hp);
    assert_eq!(area.st.units[0].stat(stat::HITPOINTS), cur_hp);
    assert_eq!(area.st.units[0].stat(cstat::MAXMANA), after_bo_mana);
    assert_eq!(area.st.units[0].stat(cstat::MAXSTAMINA), after_wolf_stam);
    assert_eq!(area.st.units[0].stat(cstat::STAMINA), cur_stam);

    // 4. Exit Werewolf: Battle Orders + Oak Sage + gear must remain intact without dropping!
    assert!(!area.with_ctx(|ctx| ctx.druid_do(0, SKILL_WEREWOLF, 1)));
    cur_hp = expected_scaled(cur_hp, after_wolf_hp, after_oak_hp);
    cur_stam = expected_scaled(cur_stam, after_wolf_stam, after_bo_stam);
    assert_eq!(area.st.units[0].stat(stat::MAXHP), after_oak_hp);
    assert_eq!(area.st.units[0].stat(stat::HITPOINTS), cur_hp);
    assert_eq!(area.st.units[0].stat(cstat::MAXSTAMINA), after_bo_stam);
    assert_eq!(area.st.units[0].stat(cstat::STAMINA), cur_stam);

    // 5. Enter Werebear (+75% life) and then expire buffs one by one.
    assert!(area.with_ctx(|ctx| ctx.druid_do(0, SKILL_WEREBEAR, 1)));
    let bear_idx = area.st.units[0].states.by_state(140).expect("Werebear state list");
    let bear_hp_pct = area.st.units[0].states.lists[bear_idx].base(stat::ITEM_MAXHP_PERCENT);
    assert!(bear_hp_pct > 0);
    let after_bear_hp = direct_hp + vit_life + apply_percent(direct_hp, 10 + bo_pct + oak_pct + bear_hp_pct, 100);
    cur_hp = expected_scaled(cur_hp, after_oak_hp, after_bear_hp);
    assert_eq!(area.st.units[0].stat(stat::MAXHP), after_bear_hp);
    assert_eq!(area.st.units[0].stat(stat::HITPOINTS), cur_hp);

    // Verify equipment resync while all buffs are active never double-counts gear.
    crate::item::stats::sync_player(&mut area.st, 0, 0);
    assert_eq!(area.st.units[0].stat(stat::MAXHP), after_bear_hp);
    assert_eq!(area.st.units[0].stat(cstat::MAXMANA), after_bo_mana);
    assert_eq!(area.st.units[0].stat(cstat::MAXSTAMINA), after_bo_stam);

    // Expire buffs one by one in timeout order (Oak Sage -> Battle Orders -> Werebear).
    let bo_state = rules.skills[SKILL_BATTLE_ORDERS as usize].aurastate as u32;
    let oak_end = area.st.units[0].states.lists[area.st.units[0].states.by_state(oak_state).unwrap()].timeout as u32;
    let bo_end = area.st.units[0].states.lists[area.st.units[0].states.by_state(bo_state).unwrap()].timeout as u32;
    let bear_end = area.st.units[0].states.lists[area.st.units[0].states.by_state(140).unwrap()].timeout as u32;
    assert!(oak_end < bo_end && bo_end < bear_end, "expected oak ({oak_end}) < bo ({bo_end}) < bear ({bear_end})");

    // Oak Sage drops: Battle Orders + Werebear + gear stay active.
    area.st.frame = oak_end;
    area.dispatch_timer_families(area.st.frame as i32, &[TimerFamily::Player]);
    let after_oak_drop_hp = direct_hp + vit_life + apply_percent(direct_hp, 10 + bo_pct + bear_hp_pct, 100);
    cur_hp = expected_scaled(cur_hp, after_bear_hp, after_oak_drop_hp);
    assert_eq!(area.st.units[0].stat(stat::MAXHP), after_oak_drop_hp);
    assert_eq!(area.st.units[0].stat(stat::HITPOINTS), cur_hp);
    assert_eq!(area.st.units[0].stat(cstat::MAXMANA), after_bo_mana);
    assert_eq!(area.st.units[0].stat(cstat::MAXSTAMINA), after_bo_stam);

    // Battle Orders drops: Werebear + gear stay active.
    area.st.frame = bo_end;
    area.dispatch_timer_families(area.st.frame as i32, &[TimerFamily::Player]);
    let after_bo_drop_hp = direct_hp + vit_life + apply_percent(direct_hp, 10 + bear_hp_pct, 100);
    cur_hp = expected_scaled(cur_hp, after_oak_drop_hp, after_bo_drop_hp);
    cur_mana = expected_scaled(cur_mana, after_bo_mana, eq_max_mana);
    cur_stam = expected_scaled(cur_stam, after_bo_stam, eq_max_stam);
    assert_eq!(area.st.units[0].stat(stat::MAXHP), after_bo_drop_hp);
    assert_eq!(area.st.units[0].stat(stat::HITPOINTS), cur_hp);
    assert_eq!(area.st.units[0].stat(cstat::MAXMANA), eq_max_mana);
    assert_eq!(area.st.units[0].stat(cstat::MANA), cur_mana);
    assert_eq!(area.st.units[0].stat(cstat::MAXSTAMINA), eq_max_stam);
    assert_eq!(area.st.units[0].stat(cstat::STAMINA), cur_stam);

    // Werebear drops: only equipment bonuses remain.
    area.st.frame = bear_end;
    area.dispatch_timer_families(area.st.frame as i32, &[TimerFamily::Player]);
    cur_hp = expected_scaled(cur_hp, after_bo_drop_hp, eq_max_hp);
    assert_eq!(area.st.units[0].stat(stat::MAXHP), eq_max_hp);
    assert_eq!(area.st.units[0].stat(stat::HITPOINTS), cur_hp);
}

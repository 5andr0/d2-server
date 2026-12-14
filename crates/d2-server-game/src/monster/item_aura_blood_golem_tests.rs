//! Regression tests for item-granted periodic auras (`UNITSTAT_item_aura` /
//! `EVENT_PERIODIC_STATS`) and Blood Golem potion life-link.

use std::sync::Arc;

use d2_gs::d2gs_messages::{ClientMessage, c2s};

use super::inventory_moves::{LOOT_SEED, loot_data};
use super::*;
use crate::egress::frame::Game;
use crate::egress::vitals::PlayerVitals;
use crate::item::affix::ModList;
use crate::item::drop::quality;
use crate::item::generate::{Item, drop_context, flag, mode as item_mode, stat as item_stat};
use crate::item::ground::Loot;
use crate::item::hireling::HirelingInventory;
use crate::item::pickup::Status;
use crate::monster::defense::stat::FIRERESIST;
use crate::monster::live::combat::{
    aura::{EVENT_PERIODIC_STATS, MODIFIERLIST_LEVEL, STAT_ITEM_AURA},
    merc_load::{HirelingTables, MercLoad, PETTYPE_GOLEM, PETTYPE_HIREABLE, SKILL_IRON_GOLEM, base_experience},
    skill_pal::PalEvent,
    summon::PetList,
};
use crate::monster::live::{Area, SpawnSpec, TimerFamily};
use crate::path::CollisionMap;

const SKILL_HOLY_SHOCK: i32 = 118;
const SKILL_MEDITATION: i32 = 120;
const SKILL_FANATICISM: i32 = 122;
const SKILL_CONVICTION: i32 = 123;
const SKILL_BLOOD_GOLEM: i32 = 85;
const BLOOD_GOLEM_CLASS: i32 = 0x122;

fn test_class_rules(class: i32) -> Rules {
    use crate::live_handoff::{ClassTables, LiveGame};
    static TABLES: std::sync::OnceLock<ClassTables> = std::sync::OnceLock::new();
    let tables = TABLES.get_or_init(|| {
        let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("D2_SERVER_TEST_DATA"));
        let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
        ClassTables::read(&mut archives).unwrap()
    });
    tables.rules(class, LiveGame { difficulty: 0, expansion: true, multiplayer: true }).unwrap()
}

fn test_hireling_tables() -> Arc<HirelingTables> {
    static TABLES: std::sync::OnceLock<Arc<HirelingTables>> = std::sync::OnceLock::new();
    TABLES
        .get_or_init(|| {
            let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("D2_SERVER_TEST_DATA"));
            let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
            let strings = archives.load_strings().unwrap();
            Arc::new(HirelingTables::load(&mut archives, &strings).unwrap())
        })
        .clone()
}

fn test_merc_plan(area: &Area, dead: bool) -> MercLoad {
    let tables = test_hireling_tables();
    let experience = base_experience(50, tables.text(true, 6, 50).unwrap().exp_per_lvl);
    let saved = d2_save::save_header::SavedHireling {
        seed: 1,
        name_index: 0,
        hireling_id: 6,
        experience: experience as u32,
        dead,
    };
    area.plan_hireling(&saved, 0).unwrap()
}

fn item_with_aura(loot: &mut Loot, code_bytes: &[u8; 3], guid: u32, aura_skill: i32, aura_level: i32) -> Item {
    let class = loot.data.tables.class_from_code(code(code_bytes)).unwrap();
    let drop = drop_context(class, quality::NORMAL, 0, 0, -1, 85, (100, 100), true, 0);
    let mut item = loot.generate_ground_item(&drop).unwrap();
    item.guid = guid;
    item.flags |= flag::IDENTIFIED;
    item.mode = item_mode::CURSOR;
    item.page = 0xFF;
    item.mods.clear();
    let key = (STAT_ITEM_AURA << 16) | (aura_skill as u32 & 0xFFFF);
    item.mods.push(ModList { state: 0, flags: 0, stats: vec![(key, aura_level)] });
    item
}

fn aura_area_with_ally_and_zombie() -> (Game, Area, UnitId, UnitId, UnitId) {
    let mut p0 = placed_archer();
    p0.guid = 1;
    p0.party_id = 1;
    p0.class = 3; // Paladin
    p0.level = 85;
    p0.unit = Some(PlayerVitals {
        position: (100, 100),
        hitpoints: 500 << 8,
        max_life: 500 << 8,
        mana: 500 << 8,
        max_mana: 500 << 8,
        stamina: 200 << 8,
        max_stamina: 200 << 8,
        ..PlayerVitals::default()
    });
    let mut p1 = placed_archer();
    p1.guid = 2;
    p1.party_id = 1;
    p1.class = 1; // Sorceress ally
    p1.level = 85;
    p1.unit = Some(PlayerVitals {
        position: (102, 100),
        hitpoints: 500 << 8,
        max_life: 500 << 8,
        mana: 500 << 8,
        max_mana: 500 << 8,
        stamina: 200 << 8,
        max_stamina: 200 << 8,
        ..PlayerVitals::default()
    });
    let game = Game { frame: 10, clients: vec![p0, p1], ..Default::default() };
    let mut spec0 = archer_spec();
    spec0.client = 0;
    spec0.strength = 200;
    spec0.dexterity = 200;
    let mut spec1 = archer_spec();
    spec1.client = 1;
    let spawn = SpawnSpec { guid: ZOMBIE_GUID, x: 104, y: 100, seed: (1, 666), room: 1, class: None, creation_level: None };
    let mut rules = test_class_rules(68);
    rules.states = super::sorc::installed_states().clone();
    let mut area = Area::new(rules, &game, &[spec0, spec1], &[spawn]);
    area.st.frame = game.frame;
    area.st.combat.rules = Some(shared().rules.clone());
    area.st.combat.parties.insert(0, 1);
    area.st.combat.parties.insert(1, 1);
    let loot = Loot::new(loot_data(), LOOT_SEED);
    area.st.loot = Some(loot);
    let zombie = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == ZOMBIE_GUID).unwrap().id;
    area.st.units[zombie as usize].set(stat::MAXHP, 50_000 << 8);
    area.st.units[zombie as usize].set(stat::HITPOINTS, 50_000 << 8);
    // Keep the zombie passive so its AI does not interfere with aura assertions.
    area.timers.cancel(TimerFamily::Monster, &zombie, crate::monster::live::EVENT_AI_THINK, 0);
    (game, area, 0, 1, zombie)
}

fn put_on_cursor(area: &mut Area, client: usize, mut item: Item) -> u32 {
    let guid = item.guid;
    item.mode = item_mode::CURSOR;
    item.body_loc = 0;
    item.page = 0xFF;
    area.st.loot.as_mut().unwrap().inventory(client).items.push(item);
    guid
}

fn equip_from_cursor(area: &mut Area, game: &mut Game, client: usize, guid: u32, body_loc: u32) {
    let pkt = ClientMessage::ItemToBody(c2s::ItemToBody { item_id: guid, body_loc }).encode();
    assert_eq!(area.move_item(game, client, &pkt), Some(Status::Ok));
}

fn unequip_to_cursor(area: &mut Area, game: &mut Game, client: usize, body_loc: u16) {
    let pkt = ClientMessage::PickupBodyItem(c2s::PickupBodyItem { body_loc }).encode();
    assert_eq!(area.move_item(game, client, &pkt), Some(Status::Ok));
}

fn drop_cursor_from_inventory(area: &mut Area, client: usize, guid: u32) {
    area.st.loot.as_mut().unwrap().inventory(client).items.retain(|i| i.guid != guid);
}

fn weapon_swap(area: &mut Area, game: &mut Game, client: usize) {
    let pkt = ClientMessage::SwitchEquip(c2s::SwitchEquip {}).encode();
    assert_eq!(area.move_item(game, client, &pkt), Some(Status::Ok));
}

fn step_frames(area: &mut Area, game: &mut Game, frames: u32) {
    for _ in 0..frames {
        area.game_loop(game).unwrap();
    }
}

fn count_aura_pulses(area: &Area, caster: UnitId, skill: i32, since: usize) -> usize {
    area.st.combat.pal.log[since..]
        .iter()
        .filter(|e| matches!(e, PalEvent::Aura { caster: c, skill: s, .. } if *c == caster && *s == skill))
        .count()
}

/// Equipping an item with `UNITSTAT_item_aura` schedules `EVENT_PERIODIC_STATS`, applies periodic
/// aura effects to allies/enemies, sums levels across multiple items granting the same aura without
/// double-firing, and deactivates cleanly on weapon-swap, unequip, and item breakage.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_player_item_aura_stacking_swap_break_and_unequip() {
    let (mut game, mut area, player, ally, zombie) = aura_area_with_ally_and_zombie();
    let rules = shared().rules.clone();
    let med_state = rules.skills[SKILL_MEDITATION as usize].aurastate as u32;
    let med_target = rules.skills[SKILL_MEDITATION as usize].auratargetstate as u32;
    let shock_state = rules.skills[SKILL_HOLY_SHOCK as usize].aurastate as u32;
    let fanat_state = rules.skills[SKILL_FANATICISM as usize].aurastate as u32;
    let fanat_target = rules.skills[SKILL_FANATICISM as usize].auratargetstate as u32;

    // 1. Equip a sword granting Meditation level 17; verify ally buff and weapon-swap cleanup.
    let insight = {
        let loot = area.st.loot.as_mut().unwrap();
        item_with_aura(loot, b"ssd", 0x9001, SKILL_MEDITATION, 17)
    };
    let insight_guid = put_on_cursor(&mut area, 0, insight);
    equip_from_cursor(&mut area, &mut game, 0, insight_guid, 4);

    assert!(
        area.timers.pending_frame(TimerFamily::Player, &player, EVENT_PERIODIC_STATS) > 0,
        "equipping Meditation item should schedule EVENT_PERIODIC_STATS"
    );
    // Advance one full 50-frame aura period.
    let log_mark = area.st.combat.pal.log.len();
    step_frames(&mut area, &mut game, 50);
    assert_eq!(count_aura_pulses(&area, player, SKILL_MEDITATION, log_mark), 1, "one Meditation pulse per 50-frame period");
    assert!(area.st.units[player as usize].state(med_state), "caster has Meditation aurastate");
    assert!(area.st.units[ally as usize].state(med_target), "party ally has Meditation auratargetstate");
    assert!(area.st.units[ally as usize].stat(cstat::MANARECOVERYBONUS) > 0, "party ally gains mana recovery bonus from Meditation");

    // Weapon-swap away: aura deactivates cleanly with no stale list or pending timer.
    weapon_swap(&mut area, &mut game, 0);
    assert!(!area.st.units[player as usize].state(med_state), "weapon swap clears Meditation aurastate");
    assert!(area.st.units[player as usize].states.by_state(med_state).is_none(), "weapon swap removes Meditation stat list");
    assert_eq!(
        area.timers.pending_frame(TimerFamily::Player, &player, EVENT_PERIODIC_STATS),
        0,
        "weapon swap cancels EVENT_PERIODIC_STATS"
    );
    let log_mark = area.st.combat.pal.log.len();
    step_frames(&mut area, &mut game, 60);
    assert_eq!(count_aura_pulses(&area, player, SKILL_MEDITATION, log_mark), 0, "no Meditation pulses while swapped away");

    // Weapon-swap back: Meditation re-activates and pulses once per period.
    weapon_swap(&mut area, &mut game, 0);
    assert!(area.timers.pending_frame(TimerFamily::Player, &player, EVENT_PERIODIC_STATS) > 0);
    let log_mark = area.st.combat.pal.log.len();
    step_frames(&mut area, &mut game, 50);
    assert_eq!(count_aura_pulses(&area, player, SKILL_MEDITATION, log_mark), 1, "Meditation resumes cleanly after swap back");

    // Unequip sword and discard from cursor.
    unequip_to_cursor(&mut area, &mut game, 0, 4);
    drop_cursor_from_inventory(&mut area, 0, insight_guid);
    assert_eq!(area.timers.pending_frame(TimerFamily::Player, &player, EVENT_PERIODIC_STATS), 0);

    // 2. Dual-item same-aura stacking (Dream helm lvl 15 + Dream shield lvl 15 => Holy Shock lvl 30).
    let (dream_helm, dream_shield) = {
        let loot = area.st.loot.as_mut().unwrap();
        (
            item_with_aura(loot, b"cap", 0x9002, SKILL_HOLY_SHOCK, 15),
            item_with_aura(loot, b"buc", 0x9003, SKILL_HOLY_SHOCK, 15),
        )
    };
    let helm_guid = put_on_cursor(&mut area, 0, dream_helm);
    equip_from_cursor(&mut area, &mut game, 0, helm_guid, 1);

    let log_mark = area.st.combat.pal.log.len();
    let hp_before_15 = area.st.units[zombie as usize].stat(stat::HITPOINTS);
    step_frames(&mut area, &mut game, 50);
    assert_eq!(count_aura_pulses(&area, player, SKILL_HOLY_SHOCK, log_mark), 1, "single Dream pulses once per period");
    let idx15 = area.st.units[player as usize].states.by_state(shock_state).expect("Holy Shock state list");
    assert_eq!(aura::list_stat(&area.st.units[player as usize].states.lists[idx15], MODIFIERLIST_LEVEL), 15);
    let dmg_15 = hp_before_15 - area.st.units[zombie as usize].stat(stat::HITPOINTS);
    assert!(dmg_15 > 0, "level 15 Holy Shock damages nearby enemy");

    // Equip second Dream (shield): levels sum to 30 and still pulse exactly once per period.
    let shield_guid = put_on_cursor(&mut area, 0, dream_shield);
    equip_from_cursor(&mut area, &mut game, 0, shield_guid, 5);
    assert_eq!(
        area.st.units[player as usize].stat(((SKILL_HOLY_SHOCK as u32) << 16) | STAT_ITEM_AURA),
        30,
        "dual Dream sums UNITSTAT_item_aura to level 30"
    );
    let log_mark = area.st.combat.pal.log.len();
    let hp_before_30 = area.st.units[zombie as usize].stat(stat::HITPOINTS);
    step_frames(&mut area, &mut game, 50);
    assert_eq!(
        count_aura_pulses(&area, player, SKILL_HOLY_SHOCK, log_mark),
        1,
        "dual Dream must not double-fire within one aura period"
    );
    let idx30 = area.st.units[player as usize].states.by_state(shock_state).expect("Holy Shock state list");
    assert_eq!(aura::list_stat(&area.st.units[player as usize].states.lists[idx30], MODIFIERLIST_LEVEL), 30);
    let dmg_30 = hp_before_30 - area.st.units[zombie as usize].stat(stat::HITPOINTS);
    assert!(dmg_30 > 0, "level 30 Holy Shock damages nearby enemy");

    // Unequip one Dream (helm): drops cleanly to level 15 without double-firing.
    // The prior level-30 state list outlives the first level-15 pulse by one frame
    // (higher-level aura precedence), then expires so the next pulse attaches level 15.
    unequip_to_cursor(&mut area, &mut game, 0, 1);
    drop_cursor_from_inventory(&mut area, 0, helm_guid);
    assert_eq!(area.st.units[player as usize].stat(((SKILL_HOLY_SHOCK as u32) << 16) | STAT_ITEM_AURA), 15);
    let log_mark = area.st.combat.pal.log.len();
    step_frames(&mut area, &mut game, 50);
    assert_eq!(
        count_aura_pulses(&area, player, SKILL_HOLY_SHOCK, log_mark),
        1,
        "unequipping one of two stacked aura items must not leave a duplicate timer"
    );
    let log_mark = area.st.combat.pal.log.len();
    step_frames(&mut area, &mut game, 50);
    assert_eq!(count_aura_pulses(&area, player, SKILL_HOLY_SHOCK, log_mark), 1);
    let idx_rem = area.st.units[player as usize].states.by_state(shock_state).expect("remaining Holy Shock list");
    assert_eq!(aura::list_stat(&area.st.units[player as usize].states.lists[idx_rem], MODIFIERLIST_LEVEL), 15);

    // Unequip the second Dream (shield): deactivates cleanly.
    unequip_to_cursor(&mut area, &mut game, 0, 5);
    drop_cursor_from_inventory(&mut area, 0, shield_guid);
    assert!(!area.st.units[player as usize].state(shock_state), "unequipping last Dream clears aurastate");
    assert!(area.st.units[player as usize].states.by_state(shock_state).is_none(), "unequipping last Dream removes aura list");
    assert_eq!(area.timers.pending_frame(TimerFamily::Player, &player, EVENT_PERIODIC_STATS), 0);
    let log_mark = area.st.combat.pal.log.len();
    step_frames(&mut area, &mut game, 60);
    assert_eq!(count_aura_pulses(&area, player, SKILL_HOLY_SHOCK, log_mark), 0);

    // 3. Equipping Fanaticism weapon and breaking it deactivates the aura cleanly.
    let mut beast = {
        let loot = area.st.loot.as_mut().unwrap();
        item_with_aura(loot, b"ssd", 0x9004, SKILL_FANATICISM, 9)
    };
    beast.set(item_stat::MAXDURABILITY, 20);
    beast.set(item_stat::DURABILITY, 5);
    let beast_guid = put_on_cursor(&mut area, 0, beast);
    equip_from_cursor(&mut area, &mut game, 0, beast_guid, 4);
    step_frames(&mut area, &mut game, 50);
    assert!(area.st.units[player as usize].state(fanat_state));
    assert!(area.st.units[ally as usize].state(fanat_target));
    assert!(area.with_game_ctx(Some(&mut game), |ctx| ctx.break_carried_item(player, beast_guid)));
    assert!(!area.st.units[player as usize].state(fanat_state), "breaking aura item clears aurastate");
    assert!(area.st.units[player as usize].states.by_state(fanat_state).is_none(), "breaking aura item removes aura list");
    assert_eq!(area.timers.pending_frame(TimerFamily::Player, &player, EVENT_PERIODIC_STATS), 0);
    let log_mark = area.st.combat.pal.log.len();
    step_frames(&mut area, &mut game, 60);
    assert_eq!(count_aura_pulses(&area, player, SKILL_FANATICISM, log_mark), 0);
}

/// Hirelings and Iron Golems activate item-granted auras on load/equip/summon, apply effects to
/// allies and enemies, and cancel timers cleanly on unequip, death, or removal.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_hireling_and_iron_golem_item_auras() {
    let mut game = Game { frame: 10, clients: vec![placed_archer()], ..Default::default() };
    game.clients[0].class = 2; // Necromancer
    game.clients[0].level = 85;
    game.clients[0].unit = Some(PlayerVitals {
        position: (100, 100),
        hitpoints: 500 << 8,
        max_life: 500 << 8,
        mana: 500 << 8,
        max_mana: 500 << 8,
        stamina: 200 << 8,
        max_stamina: 200 << 8,
        ..PlayerVitals::default()
    });
    let spawn = SpawnSpec { guid: ZOMBIE_GUID, x: 104, y: 100, seed: (1, 666), room: 1, class: None, creation_level: None };
    let mut rules = test_class_rules(68);
    rules.states = super::sorc::installed_states().clone();
    let mut classes = super::summon_tests::summon_classes().rules.clone();
    classes.push(test_class_rules(338));
    let mut area = Area::with_classes(rules, classes, &game, &[archer_spec()], &[spawn], Default::default());
    area.st.frame = game.frame;
    area.st.units[0].class_id = 2;
    area.st.combat.rules = Some(shared().rules.clone());
    area.st.combat.game_seed = crate::seed::streams::GameStream::new(Seed::from_words(0, 7));
    area.st.combat.skill_levels.insert(0, [(SKILL_IRON_GOLEM, 5)].into_iter().collect());
    area.set_hireling_tables(test_hireling_tables());

    let pet_types_len = shared().rules.summon.pet_types.len().max(PETTYPE_HIREABLE + 1);
    let mut lists = vec![PetList::default(); pet_types_len];
    lists[PETTYPE_HIREABLE].max = 1;
    lists[PETTYPE_GOLEM].max = 1;
    area.st.combat.summon.pets.insert(0, lists);

    let mut loot = Loot::new(loot_data(), LOOT_SEED);
    let mut infinity = item_with_aura(&mut loot, b"hal", 0xA001, SKILL_CONVICTION, 12);
    infinity.place_on_body(4);
    let mut gear = HirelingInventory { guid: 0x500, owner_client: 0, inventory: Default::default() };
    gear.inventory.items.push(infinity);
    loot.hirelings.push(gear);
    area.st.loot = Some(loot);

    let zombie = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == ZOMBIE_GUID).unwrap().id;
    area.st.units[zombie as usize].set(FIRERESIST, 50);
    area.timers.cancel(TimerFamily::Monster, &zombie, crate::monster::live::EVENT_AI_THINK, 0);

    // 1. Loaded hireling wearing Conviction polearm activates EVENT_PERIODIC_STATS on load.
    let plan = test_merc_plan(&area, false);
    let guard = area.place_loaded_hireling(0, &plan, 0x500, (2, 666), (102, 100), 1).unwrap();
    area.timers.cancel(TimerFamily::Monster, &guard, crate::monster::live::EVENT_AI_THINK, 0);
    assert!(
        area.timers.pending_frame(TimerFamily::Monster, &guard, EVENT_PERIODIC_STATS) > 0,
        "loaded hireling with item aura schedules EVENT_PERIODIC_STATS"
    );

    let skill_rules = shared().rules.clone();
    let conv_state = skill_rules.skills[SKILL_CONVICTION as usize].aurastate as u32;
    let conv_target = skill_rules.skills[SKILL_CONVICTION as usize].auratargetstate as u32;
    let med_target = skill_rules.skills[SKILL_MEDITATION as usize].auratargetstate as u32;

    let log_mark = area.st.combat.pal.log.len();
    step_frames(&mut area, &mut game, 50);
    assert_eq!(count_aura_pulses(&area, guard, SKILL_CONVICTION, log_mark), 1);
    assert!(area.st.units[guard as usize].state(conv_state), "hireling has Conviction aurastate");
    assert!(area.st.units[zombie as usize].state(conv_target), "nearby enemy receives hireling Conviction");
    assert!(area.st.units[zombie as usize].stat(FIRERESIST) < 50, "Conviction lowers enemy fire resist");

    // Unequip Conviction weapon from hireling (0x61 body_loc=4): deactivates cleanly.
    let cmd = |body_loc| ClientMessage::DropPickupMercItem(c2s::DropPickupMercItem { body_loc }).encode();
    assert_eq!(area.merc_equip(&mut game, 0, &cmd(4)), Some(Status::Ok));
    assert!(!area.st.units[guard as usize].state(conv_state), "unequipping merc aura clears aurastate");
    assert!(area.st.units[guard as usize].states.by_state(conv_state).is_none());
    assert_eq!(area.timers.pending_frame(TimerFamily::Monster, &guard, EVENT_PERIODIC_STATS), 0);
    let log_mark = area.st.combat.pal.log.len();
    step_frames(&mut area, &mut game, 60);
    assert_eq!(count_aura_pulses(&area, guard, SKILL_CONVICTION, log_mark), 0);

    // Re-equip Conviction weapon onto hireling (0x61 body_loc=0): resumes pulsing.
    assert_eq!(area.merc_equip(&mut game, 0, &cmd(0)), Some(Status::Ok));
    assert!(area.timers.pending_frame(TimerFamily::Monster, &guard, EVENT_PERIODIC_STATS) > 0);
    let log_mark = area.st.combat.pal.log.len();
    step_frames(&mut area, &mut game, 50);
    assert_eq!(count_aura_pulses(&area, guard, SKILL_CONVICTION, log_mark), 1);

    // Killing the hireling cancels EVENT_PERIODIC_STATS; resurrecting re-arms it cleanly.
    area.with_ctx(|ctx| ctx.kill_monster_by(guard, None, true));
    assert_eq!(area.timers.pending_frame(TimerFamily::Monster, &guard, EVENT_PERIODIC_STATS), 0);
    let log_mark = area.st.combat.pal.log.len();
    step_frames(&mut area, &mut game, 60);
    assert_eq!(count_aura_pulses(&area, guard, SKILL_CONVICTION, log_mark), 0);
    assert_eq!(area.resurrect_merc(Some(&mut game), 0, 0x500), Some(0x500));
    area.timers.cancel(TimerFamily::Monster, &guard, crate::monster::live::EVENT_AI_THINK, 0);
    assert!(area.timers.pending_frame(TimerFamily::Monster, &guard, EVENT_PERIODIC_STATS) > 0);
    let log_mark = area.st.combat.pal.log.len();
    step_frames(&mut area, &mut game, 50);
    assert_eq!(count_aura_pulses(&area, guard, SKILL_CONVICTION, log_mark), 1);

    // 2. Iron Golem summoned from a metal ground item granting Meditation level 17.
    let ground_guid = {
        let loot = area.st.loot.as_mut().unwrap();
        let guid = loot.place(&mut CollisionMap::default(), *b"hal ", (101, 100), 1, true, None).unwrap();
        let idx = loot.find(guid).unwrap();
        let item = &mut loot.items[idx].item;
        item.flags |= flag::IDENTIFIED;
        let key = (STAT_ITEM_AURA << 16) | (SKILL_MEDITATION as u32 & 0xFFFF);
        item.mods.push(ModList { state: 0, flags: 0, stats: vec![(key, 17)] });
        guid
    };
    area.st.combat.summon.item_target.insert(0, ground_guid);
    let before_units = area.st.units.len();
    area.with_game_ctx(Some(&mut game), |ctx| ctx.nec_do(0, SKILL_IRON_GOLEM, 5));
    let golem = area.st.units[before_units..]
        .iter()
        .find(|u| u.kind == UNIT_MONSTER && u.class_id == 291)
        .expect("summoned Iron Golem")
        .id;
    area.timers.cancel(TimerFamily::Monster, &golem, crate::monster::live::EVENT_AI_THINK, 0);
    assert!(
        area.timers.pending_frame(TimerFamily::Monster, &golem, EVENT_PERIODIC_STATS) > 0,
        "Iron Golem created from aura item schedules EVENT_PERIODIC_STATS"
    );
    let log_mark = area.st.combat.pal.log.len();
    step_frames(&mut area, &mut game, 50);
    assert_eq!(count_aura_pulses(&area, golem, SKILL_MEDITATION, log_mark), 1);
    assert!(area.st.units[0].state(med_target), "Necromancer owner receives Iron Golem Meditation");
    assert!(area.st.units[0].stat(cstat::MANARECOVERYBONUS) > 0);

    // Freeing the Iron Golem cancels its periodic aura timer.
    area.with_ctx(|ctx| ctx.free_unit(golem));
    assert_eq!(area.timers.pending_frame(TimerFamily::Monster, &golem, EVENT_PERIODIC_STATS), 0);
    let log_mark = area.st.combat.pal.log.len();
    step_frames(&mut area, &mut game, 60);
    assert_eq!(count_aura_pulses(&area, golem, SKILL_MEDITATION, log_mark), 0);
}

/// Drinking Healing and Rejuvenation potions with a living Blood Golem diverts `Param5%` to heal
/// the golem and subtracts only the actual heal applied to the golem from the player's restoration.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_blood_golem_potion_life_link() {
    let mut client = placed_archer();
    client.guid = 1;
    client.class = 2; // Necromancer (life_bonus = 1x)
    client.level = 50;
    client.unit = Some(PlayerVitals {
        position: (100, 100),
        hitpoints: 200 << 8,
        max_life: 1000 << 8,
        mana: 100 << 8,
        max_mana: 500 << 8,
        stamina: 100 << 8,
        max_stamina: 200 << 8,
        ..PlayerVitals::default()
    });
    let mut game = Game { frame: 100, clients: vec![client], ..Default::default() };
    let mut spec = archer_spec();
    spec.vitality = 0; // Keep healing potion double-roll deterministic.
    spec.energy = 0;
    let spawn = SpawnSpec { guid: ZOMBIE_GUID, x: 108, y: 100, seed: (1, 666), room: 1, class: None, creation_level: None };
    let mut rules = test_class_rules(68);
    rules.states = super::sorc::installed_states().clone();
    let mut classes = super::summon_tests::summon_classes().rules.clone();
    classes.push(test_class_rules(338));
    let mut area = Area::with_classes(rules, classes, &game, &[spec], &[spawn], Default::default());
    area.st.frame = game.frame;
    area.st.units[0].class_id = 2;
    area.st.units[0].set(stat::VITALITY, 0);
    area.st.units[0].set(stat::ENERGY, 0);
    area.st.combat.rules = Some(shared().rules.clone());
    area.st.combat.game_seed = crate::seed::streams::GameStream::new(Seed::from_words(0, 7));
    area.st.combat.skill_levels.insert(0, [(SKILL_BLOOD_GOLEM, 5)].into_iter().collect());
    area.set_hireling_tables(test_hireling_tables());

    let pet_types_len = shared().rules.summon.pet_types.len().max(PETTYPE_HIREABLE + 1);
    let mut lists = vec![PetList::default(); pet_types_len];
    lists[PETTYPE_HIREABLE].max = 1;
    lists[PETTYPE_GOLEM].max = 1;
    area.st.combat.summon.pets.insert(0, lists);
    area.st.loot = Some(Loot::new(loot_data(), LOOT_SEED));

    // Place both a hireling and a Blood Golem so triple-borrowing and `use_merc` are also exercised.
    let plan = test_merc_plan(&area, false);
    let merc = area.place_loaded_hireling(0, &plan, 0x500, (2, 666), (101, 100), 1).unwrap();
    area.st.combat.sorc.cursor.insert(0, (102, 100));
    area.with_ctx(|ctx| ctx.nec_do(0, SKILL_BLOOD_GOLEM, 5));
    let golem = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.class_id == BLOOD_GOLEM_CLASS).unwrap().id;
    let param5 = shared().rules.skills[SKILL_BLOOD_GOLEM as usize].param[5];
    assert!(param5 > 0, "Blood Golem param[5] must be positive (got {param5})");

    let give_belt_potion = |area: &mut Area, code_bytes: &[u8; 4], slot: i32| -> u32 {
        let loot = area.st.loot.as_mut().unwrap();
        let guid = loot.place(&mut CollisionMap::default(), *code_bytes, (100, 100), 1, true, None).unwrap();
        let idx = loot.find(guid).unwrap();
        let mut item = loot.take_from_ground(&mut CollisionMap::default(), idx);
        item.mode = item_mode::BELT;
        item.page = 0xFF;
        item.pos = (slot, 0);
        loot.inventory(0).items.push(item);
        guid
    };

    // 1. Rejuvenation potion (35%) with damaged Blood Golem: diverts Param5% to golem.
    area.st.units[golem as usize].set(stat::MAXHP, 1000 << 8);
    area.st.units[golem as usize].set(stat::HITPOINTS, 100 << 8);
    {
        let v = game.clients[0].unit.as_mut().unwrap();
        v.hitpoints = 200 << 8;
        v.max_life = 1000 << 8;
    }
    let pot = give_belt_potion(&mut area, b"rvs ", 0);
    assert_eq!(area.use_belt(&mut game, 0, pot, false), Some(Status::Ok));
    let raw_rejuv = crate::item::affix::apply_percent(1000 << 8, 35, 100);
    let expected_golem_heal = param5 * raw_rejuv / 100;
    assert_eq!(area.st.units[golem as usize].stat(stat::HITPOINTS), (100 << 8) + expected_golem_heal);
    assert_eq!(game.clients[0].unit.as_ref().unwrap().hitpoints, (200 << 8) + raw_rejuv - expected_golem_heal);

    // 2. Full Rejuvenation (100%) when Blood Golem is only missing 50 HP (< Param5% of 1000):
    //    only the actual 50 HP healed on the golem is subtracted from the player's heal.
    area.st.units[golem as usize].set(stat::HITPOINTS, 950 << 8);
    {
        let v = game.clients[0].unit.as_mut().unwrap();
        v.hitpoints = 20 << 8;
        v.max_life = 1000 << 8;
    }
    let pot = give_belt_potion(&mut area, b"rvl ", 0);
    assert_eq!(area.use_belt(&mut game, 0, pot, false), Some(Status::Ok));
    assert_eq!(area.st.units[golem as usize].stat(stat::HITPOINTS), 1000 << 8);
    assert_eq!(game.clients[0].unit.as_ref().unwrap().hitpoints, (20 << 8) + (1000 << 8) - (50 << 8));

    // 3. Rejuvenation potion when Blood Golem is already at full HP: player gets full 35%.
    area.st.units[golem as usize].set(stat::HITPOINTS, 1000 << 8);
    {
        let v = game.clients[0].unit.as_mut().unwrap();
        v.hitpoints = 200 << 8;
        v.max_life = 1000 << 8;
    }
    let pot = give_belt_potion(&mut area, b"rvs ", 0);
    assert_eq!(area.use_belt(&mut game, 0, pot, false), Some(Status::Ok));
    assert_eq!(area.st.units[golem as usize].stat(stat::HITPOINTS), 1000 << 8);
    assert_eq!(game.clients[0].unit.as_ref().unwrap().hitpoints, (200 << 8) + raw_rejuv);

    // 4. Healing potion (`hp5 `, timed HPREGEN):
    //    First measure baseline full-HP golem regen (0 diverted to golem).
    area.st.units[golem as usize].set(stat::MAXHP, 10_000 << 8);
    area.st.units[golem as usize].set(stat::HITPOINTS, 10_000 << 8);
    {
        let v = game.clients[0].unit.as_mut().unwrap();
        v.hitpoints = 200 << 8;
        v.health_pot = None;
        v.hpregen = 0;
        v.state_gfx = 0;
    }
    let pot = give_belt_potion(&mut area, b"hp5 ", 0);
    assert_eq!(area.use_belt(&mut game, 0, pot, false), Some(Status::Ok));
    let full_pot = game.clients[0].unit.as_ref().unwrap().health_pot.expect("health_pot list");
    let full_len = full_pot.expire_frame - game.frame as i32;
    let base_regen = full_pot.regen;
    assert!(full_len > 0 && base_regen > 0);
    let scaled_hp5 = {
        let loot = area.st.loot.as_ref().unwrap();
        let class = loot.data.tables.class_from_code(u32::from_le_bytes(*b"hp5 ")).unwrap();
        let row = loot.data.tables.item(class).unwrap();
        let mut seed = Seed::from_words(1, 2);
        struct ZeroCtx<'a>(&'a mut Seed);
        impl crate::item::calc::ItemCalcContext for ZeroCtx<'_> {
            fn seed(&mut self) -> &mut Seed { self.0 }
            fn stat_by_type(&mut self, _: i32, _: i32) -> i32 { 0 }
        }
        let val = crate::item::calc::evaluate_item_formula(&loot.data.items_code, row.spell_calc(0), &mut ZeroCtx(&mut seed));
        let stat = row.spell_stat(0) as usize;
        let shift = u32::from(loot.data.tables.stat_save[stat].val_shift);
        (val << 8) << shift
    };
    assert_eq!(base_regen, scaled_hp5 / full_len);

    // Now drink `hp5 ` with a damaged Blood Golem: Param5% of `scaled_hp5` heals the golem immediately
    // and is subtracted from the player's timed HPREGEN gain.
    area.st.units[golem as usize].set(stat::HITPOINTS, 100 << 8);
    {
        let v = game.clients[0].unit.as_mut().unwrap();
        v.health_pot = None;
        v.hpregen = 0;
        v.state_gfx = 0;
    }
    let pot = give_belt_potion(&mut area, b"hp5 ", 0);
    assert_eq!(area.use_belt(&mut game, 0, pot, false), Some(Status::Ok));
    let share_hp5 = param5 * scaled_hp5 / 100;
    assert_eq!(area.st.units[golem as usize].stat(stat::HITPOINTS), (100 << 8) + share_hp5);
    assert_eq!(
        game.clients[0].unit.as_ref().unwrap().health_pot.unwrap().regen,
        (scaled_hp5 - share_hp5) / full_len
    );

    // Partially-damaged Blood Golem missing only 500 fixed-point HP (< share_hp5):
    let missing = 500;
    assert!(missing < share_hp5);
    area.st.units[golem as usize].set(stat::HITPOINTS, (10_000 << 8) - missing);
    {
        let v = game.clients[0].unit.as_mut().unwrap();
        v.health_pot = None;
        v.hpregen = 0;
        v.state_gfx = 0;
    }
    let pot = give_belt_potion(&mut area, b"hp5 ", 0);
    assert_eq!(area.use_belt(&mut game, 0, pot, false), Some(Status::Ok));
    assert_eq!(area.st.units[golem as usize].stat(stat::HITPOINTS), 10_000 << 8);
    assert_eq!(
        game.clients[0].unit.as_ref().unwrap().health_pot.unwrap().regen,
        (scaled_hp5 - missing) / full_len
    );

    // 5. Feeding a potion to the hireling does NOT divert healing to the Blood Golem.
    area.st.units[golem as usize].set(stat::HITPOINTS, 100 << 8);
    area.st.units[merc as usize].set(stat::MAXHP, 500 << 8);
    area.st.units[merc as usize].set(stat::HITPOINTS, 100 << 8);
    let pot = give_belt_potion(&mut area, b"rvs ", 0);
    assert_eq!(area.use_belt(&mut game, 0, pot, true), Some(Status::Ok));
    assert_eq!(area.st.units[golem as usize].stat(stat::HITPOINTS), 100 << 8, "merc potion must not heal Blood Golem");
    assert!(area.st.units[merc as usize].stat(stat::HITPOINTS) > 100 << 8);

    // 6. A dead Blood Golem does not divert player potion healing.
    area.st.units[golem as usize].mode = mode::DEAD;
    area.st.units[golem as usize].set(stat::HITPOINTS, 0);
    {
        let v = game.clients[0].unit.as_mut().unwrap();
        v.hitpoints = 200 << 8;
        v.max_life = 1000 << 8;
    }
    let pot = give_belt_potion(&mut area, b"rvs ", 0);
    assert_eq!(area.use_belt(&mut game, 0, pot, false), Some(Status::Ok));
    assert_eq!(area.st.units[golem as usize].stat(stat::HITPOINTS), 0);
    assert_eq!(game.clients[0].unit.as_ref().unwrap().hitpoints, (200 << 8) + raw_rejuv);
}

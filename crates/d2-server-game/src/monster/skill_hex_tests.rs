//! Exercise live skills and events with synthetic formulas and installed native tables.

use super::*;
use crate::monster::{live::Area, live_tests::kill_award_area, tables::flag};

const CASTER: UnitId = 0;
const TARGET: UnitId = 2;

fn fixture() -> Area {
    let mut area = kill_award_area();
    area.st.rules.native_d2r = true;
    area.st.rules.class.flags2 |= 1 << flag::IS_ATT;
    area.st.rules.states.flags.resize(230, 0);
    area.st.rules.states.stats.resize(370, Default::default());
    area.st.units[TARGET as usize].set(stat::HITPOINTS, 100 << 8);
    area.st.units[TARGET as usize].set(stat::MAXHP, 100 << 8);
    let mut rules = CombatRules::default();
    rules.sorc.state_groups.resize(230, 0);
    rules.summon.stat_events.resize(370, [0; 4]);
    rules.summon.stat_events[86] = [9, 0, 28, 0];
    rules.summon.stat_events[138] = [9, 0, 17, 0];

    let mut code = vec![0];
    let mut constant = |value: i16| {
        let start = code.len() as i32;
        code.push(8);
        code.extend(value.to_le_bytes());
        code.push(0);
        start
    };
    let blank = SkillRow {
        srvmissile: [-1; 4], auraevent: [-1; 3], aurastat: [-1; 6], passivestat: [-1; 14],
        e_dmg_sym_per_calc: -1, ..SkillRow::default()
    };
    let mut rows = vec![blank; PURGE_EXPLOSION as usize + 1];
    let mastery = &mut rows[LEVITATE as usize];
    mastery.passivestate = 197;
    mastery.passiveitype = 12;
    mastery.passivestat = std::array::from_fn(|k| [344, 203, 342, 343, -1].get(k).copied().unwrap_or(-1));
    mastery.passivecalc = std::array::from_fn(|k| [constant(3), constant(-4), constant(8), constant(12), -1].get(k).copied().unwrap_or(-1));

    for (skill, state, mark) in [(BANE, 198, 199), (SIPHON, 200, 201), (PURGE, 202, 217)] {
        let row = &mut rows[skill as usize];
        row.srvdofunc = 23;
        row.aurastate = state;
        row.auratargetstate = mark;
        row.auralencalc = constant(300);
        row.calc[0] = constant(50);
        row.auraevent = [if skill == PURGE { 5 } else { 7 }, 6, 15];
        row.auraeventfunc = [36; 3];
        rules.sorc.state_groups[state as usize] = 6;
        rules.sorc.state_groups[mark as usize] = 7;
    }
    let bane = &mut rows[BANE as usize];
    bane.aurastat[0] = 171;
    bane.aurastatcalc[0] = constant(-20);
    bane.passivestat[0] = cstat::MAGICMINDAM as i32;
    bane.passivecalc[0] = constant(4);

    let siphon = &mut rows[SIPHON as usize];
    siphon.passivestat = std::array::from_fn(|k| [-1, -1, 86, -1, 138].get(k).copied().unwrap_or(-1));
    siphon.passivecalc[2] = constant(3);
    siphon.passivecalc[4] = constant(2);

    let purge = &mut rows[PURGE as usize];
    purge.param[0] = 39;
    purge.calc[1] = constant(100);
    purge.calc[2] = constant(2);
    purge.aurarangecalc = constant(3);
    purge.result_flags = 32;

    let ward = &mut rows[PSYCHIC_WARD as usize];
    ward.srvdofunc = 18;
    ward.aurastate = 206;
    ward.aurastat[..2].copy_from_slice(&[361, 362]);
    ward.aurastatcalc[..2].fill(constant(10 << 8));
    ward.auraevent = [11, 1, -1];
    ward.auraeventfunc = [40, 37, 0];
    ward.calc[0] = constant(17);
    rules.sorc.state_groups[206] = 1;

    let blast = &mut rows[ELDRITCH_BLAST as usize];
    blast.srvstfunc = 28;
    blast.srvdofunc = 165;
    blast.srvmissile[1] = 1;
    blast.flags = 0x40;
    blast.aurastate = 221;
    blast.auralencalc = constant(120);
    blast.aurarangecalc = constant(8);
    blast.perdelay = constant(10);
    blast.calc[0] = constant(25);
    blast.calc[1] = constant(50);
    blast.hit_flags = 64;
    for skill in [PURGE, ELDRITCH_BLAST] {
        let row = &mut rows[skill as usize];
        row.etype = 3;
        row.hit_shift = 8;
        row.emin = 4;
        row.emax = 4;
    }
    rules.skill_code = code.into();
    rules.skills = rows.into();
    area.st.combat.rules = Some(rules);
    area
}

fn trigger(ctx: &mut Ctx<'_>, kind: u8) -> i32 {
    let mut hit = Damage { result_flags: 1, ..Damage::default() };
    ctx.dispatch_sorc_events(kind, CASTER, Other::Unit(TARGET), Some(&mut hit))
}

#[test]
fn levitation_mastery_uses_the_equipped_weapon_type_layer() {
    let mut area = fixture();
    area.st.combat.skill_levels.entry(CASTER).or_default().insert(LEVITATE, 1);
    assert!(skill_cast::apply_passive_skills(&mut area.st, CASTER).is_empty());
    let weapon = WeaponProfile { types: vec![12], ..Default::default() };
    area.with_ctx(|ctx| {
        assert_eq!([0, 1, 2].map(|kind| ctx.item_bonus(CASTER, &weapon, kind)), [8, 12, 3]);
        assert_eq!(ctx.u(CASTER).stat(layer(12, 203)), -4);
        assert_eq!(ctx.u(CASTER).stat(203), 0);
        assert_eq!(ctx.item_bonus(CASTER, &WeaponProfile::default(), 0), 0);
    });
}

#[test]
#[ignore = "requires a native installation via D2_SERVER_TEST_DATA_D2R"]
fn levitation_mastery_native_equip_pickup_load_and_recheck() {
    use crate::item::{
        generate::{PAGE_NONE, flag as item_flag, mode as item_mode},
        ground::{GroundItem, Loot, LootData},
        item_save_replenish_tests::make_item,
        stats, tables::SKILLS_MEMBER,
    };
    use crate::monster::{
        states::{ITEMSTATCOST_MEMBER, STATES_MEMBER, StateRules},
        tables::{EXPERIENCE_MEMBER, ExperienceTable},
    };
    use crate::player_classes::PlayerClasses;
    use std::{env, sync::Arc};

    let roots = env::var_os("D2_SERVER_TEST_DATA_D2R").expect("set D2_SERVER_TEST_DATA_D2R");
    for path in env::split_paths(&roots) {
        let mut source = crate::data_source::DataSource::open_native_d2r(&path).unwrap();
        let data = Arc::new(LootData::load(&mut source).unwrap());
        let mut read = |name| source.read_gameplay(name).unwrap().unwrap().bytes;
        let mut area = kill_award_area();
        area.st.rules.native_d2r = true;
        area.st.rules.expansion = true;
        area.st.rules.states = StateRules::parse(&read(STATES_MEMBER), &read(ITEMSTATCOST_MEMBER)).unwrap();
        area.st.rules.experience = ExperienceTable::parse_for(&read(EXPERIENCE_MEMBER), PlayerClasses::RotW).unwrap();
        let skills = read(SKILLS_MEMBER);
        let mut combat = CombatRules {
            skills: tables::skill_rows(&skills, &data.tables).unwrap().into(),
            skill_code: read(tables::SKILLSCODE_MEMBER).into(),
            ..Default::default()
        };
        tables::load_native_parameters(
            &mut combat, &read(crate::item::tables::CHARSTATS_MEMBER), &skills,
            &read(r"data\global\excel\skills_ext.bin"), &read(tables::MISSILES_MEMBER),
        ).unwrap();
        area.st.combat.rules = Some(combat);
        let unit = &mut area.st.units[0];
        unit.class_id = 7;
        unit.set(stat::LEVEL, 40);
        unit.set(stat::STRENGTH, 50);
        unit.set(stat::DEXTERITY, 36);
        // Neither the unlayered stat nor a more specific type grants the mastery.
        unit.set(203, -90);
        unit.set(layer(data.tables.type_from_code(b"swor").unwrap(), 203), -90);
        // kill_award_area contains two connected players in the same room.
        let mut loot = Loot::new(data.clone(), 2);
        loot.set_native_inventory_owner(0, 7, 3).unwrap();
        let sword = make_item(&data.tables, 100, b"lsd ", item_mode::CONTAINER, 0, 0);
        loot.inventory(0).items.push(sword);
        area.st.loot = Some(loot);
        let wearer = item_bridge::wearer(&area.st, CASTER);
        assert!(!area.st.loot.as_mut().unwrap().equip_stored_item(0, 100, 4, &wearer));
        area.st.combat.set_player_skill(CASTER, LEVITATE, 5);
        assert!(stats::refresh_levitation(&mut area.st, CASTER));
        let wearer = item_bridge::wearer(&area.st, CASTER);
        assert_eq!(wearer.weapon_req_percent, -10);
        let loot = area.st.loot.as_mut().unwrap();
        assert!(loot.equip_stored_item(0, 100, 4, &wearer));

        // Load with a lower rank and a skill bonus on a separate item.
        let mut cap = make_item(&data.tables, 101, b"cap ", item_mode::EQUIPMENT, PAGE_NONE, 1);
        cap.set(cstat::ITEM_ALLSKILLS, 1);
        loot.inventory(0).items.push(cap);
        area.st.combat.skill_levels.get_mut(&CASTER).unwrap().remove(&LEVITATE);
        assert!(stats::refresh_levitation(&mut area.st, CASTER));
        area.st.combat.set_player_skill(CASTER, LEVITATE, 4);
        assert!(stats::recheck_loaded_equipment(&mut area.st, CASTER, 0));
        let usable = |area: &Area| stats::usable(&area.st.loot.as_ref().unwrap().inventories[0].items[0]);
        assert!(usable(&area));
        // A later slot can grant the same bonus provisionally but fail its own level check.
        let mut ring = make_item(&data.tables, 103, b"rin ", item_mode::EQUIPMENT, PAGE_NONE, 6);
        ring.set(cstat::ITEM_ALLSKILLS, 1);
        ring.set(92, 50);
        area.st.loot.as_mut().unwrap().inventory(0).items[1] = ring;
        assert!(stats::recheck_loaded_equipment(&mut area.st, CASTER, 0));
        assert!(!usable(&area));
        area.st.combat.set_player_skill(CASTER, LEVITATE, 5);
        stats::recalc_equipment(&mut area.st, CASTER, 0, None);
        assert!(usable(&area));
        area.st.combat.skill_levels.get_mut(&CASTER).unwrap().remove(&LEVITATE);
        stats::recalc_equipment(&mut area.st, CASTER, 0, None);
        assert!(!usable(&area));

        // Pick up a fresh sword with empty hands and a boosted mastery at the cap.
        area.st.combat.set_player_skill(CASTER, LEVITATE, 20);
        area.st.units[0].set(cstat::ITEM_ALLSKILLS, 6);
        area.st.units[0].set(stat::STRENGTH, 28);
        area.st.units[0].set(stat::DEXTERITY, 20);
        area.st.loot.as_mut().unwrap().inventory(0).items.clear();
        assert!(stats::refresh_levitation(&mut area.st, CASTER));
        let game = Game { clients: vec![Default::default(), Default::default()], ..Default::default() };
        let (_, picker) = area.picker(&game, 0).unwrap();
        assert_eq!(picker.wearer().weapon_req_percent, -50);
        let loot = area.st.loot.as_mut().unwrap();
        let mut item = make_item(&data.tables, 102, b"lsd ", item_mode::GROUND, PAGE_NONE, 0);
        item.pos = picker.pos;
        loot.put_on_ground(&mut area.st.map, GroundItem::new(item, picker.room));
        assert!(!loot.pick_to_inventory(&mut area.st.map, 0, &picker, 102));
        let picked = &loot.inventory(0).items[0];
        assert_eq!((picked.mode, picked.body_loc, picked.flags & item_flag::DISABLED), (item_mode::EQUIPMENT, 4, 0));

        loot.set_native_inventory_owner(0, 0, 2).unwrap();
        assert_eq!(item_bridge::wearer(&area.st, CASTER).weapon_req_percent, 0);
    }
}

#[test]
fn hexes_replace_bonuses_and_penalties_separately_and_share_kill_events() {
    let mut area = fixture();
    area.with_ctx(|ctx| {
        ctx.dispatch_srvdofunc(CASTER, BANE, 1, 23);
        assert_eq!(ctx.u(CASTER).stat(cstat::MAGICMINDAM), 4);
        assert_eq!(ctx.u(CASTER).stat(171), 0);
        assert_eq!(ctx.dispatch_sorc_events(15, CASTER, Other::Unit(1), None), 0);
        assert_eq!(ctx.dispatch_sorc_events(7, CASTER, Other::Unit(TARGET), Some(&mut Damage::default())), 0);
        assert_eq!(trigger(ctx, 7), 1);
        assert_eq!(ctx.u(TARGET).stat(171), -20);
        ctx.um(CASTER).item_stats.insert(86 << 16, 1);
        ctx.dispatch_srvdofunc(CASTER, SIPHON, 1, 23);
        assert_eq!(ctx.u(CASTER).stat(cstat::MAGICMINDAM), 0);
        assert!(ctx.u(TARGET).state(199));
        assert_eq!(trigger(ctx, 6), 1);
        assert!(ctx.u(TARGET).state(201));
        assert_eq!(ctx.u(TARGET).stat(171), 0);

        ctx.um(CASTER).set(stat::HITPOINTS, 1 << 8);
        ctx.um(CASTER).set(cstat::MANA, 0);
        item_events::sync_player_item_events(ctx.st, CASTER);
        trigger(ctx, 9);
        assert_eq!(ctx.u(CASTER).stat(stat::HITPOINTS), 5 << 8);
        assert_eq!(ctx.u(CASTER).stat(cstat::MANA), 2 << 8);
        ctx.dispatch_srvdofunc(CASTER, BANE, 1, 23);
        trigger(ctx, 9);
        assert_eq!(ctx.u(CASTER).stat(stat::HITPOINTS), 6 << 8);
        assert_eq!(ctx.u(CASTER).stat(cstat::MANA), 2 << 8);
    });
    area.st.frame += 51;
    area.with_ctx(|ctx| {
        ctx.remove_stat_lists_after_timeout(TARGET);
        assert!(!ctx.u(TARGET).state(201));
        assert!(ctx.u(CASTER).state(198));
    });
}

#[test]
fn psychic_ward_absorbs_only_to_capacity_and_unregisters_on_break() {
    let mut area = fixture();
    area.with_ctx(|ctx| {
        ctx.dispatch_srvdofunc(CASTER, PSYCHIC_WARD, 1, 18);
        let mut hit = Damage { phys: 3 << 8, fire: 2 << 8, pois: 13, result_flags: 1, ..Damage::default() };
        assert_eq!(ctx.dispatch_sorc_events(11, CASTER, Other::Unit(TARGET), Some(&mut hit)), 1);
        assert_eq!((hit.phys, hit.fire, hit.pois), (0, 0, 13));
        assert_eq!((ctx.u(CASTER).stat(361), ctx.u(CASTER).stat(362)), (5 << 8, 10 << 8));
        trigger(ctx, 1);
        assert!(ctx.u(TARGET).state(STATE_STUNNED));
        hit.mag = 8 << 8;
        ctx.dispatch_sorc_events(11, CASTER, Other::Unit(TARGET), Some(&mut hit));
        assert_eq!(hit.mag, 3 << 8);
        assert!(!ctx.u(CASTER).state(206));
        assert_eq!(trigger(ctx, 1), 0);
    });
}

#[test]
fn purge_refresh_preserves_remaining_explosions_and_does_not_recurse() {
    let mut area = fixture();
    area.with_ctx(|ctx| {
        ctx.dispatch_srvdofunc(CASTER, PURGE, 1, 23);
        assert_eq!(trigger(ctx, 5), 1);
        assert_eq!(ctx.dispatch_sorc_events(1, TARGET, Other::Unit(CASTER), None), 1);
        assert_eq!(ctx.u(TARGET).stat(stat::HITPOINTS), 96 << 8);
        assert!(ctx.u(TARGET).state(217));
        assert_eq!(trigger(ctx, 15), 1);
        assert_eq!(ctx.dispatch_sorc_events(2, TARGET, Other::Unit(CASTER), None), 1);
        assert_eq!(ctx.u(TARGET).stat(stat::HITPOINTS), 92 << 8);
        assert!(!ctx.u(TARGET).state(217));
        assert_eq!(ctx.dispatch_sorc_events(1, TARGET, Other::Unit(CASTER), None), 0);
    });
}

#[test]
fn eldritch_blast_pulses_only_on_existing_hexes_and_refreshes_their_timer() {
    let mut area = fixture();
    area.st.combat.skill_levels.entry(CASTER).or_default().insert(ELDRITCH_BLAST, 1);
    area.with_ctx(|ctx| {
        assert!(ctx.ass_start(CASTER, ELDRITCH_BLAST, 1));
        assert!(ctx.dispatch_srvdofunc(CASTER, ELDRITCH_BLAST, 1, 165));
        assert_eq!(ctx.u(TARGET).stat(stat::HITPOINTS), 100 << 8);
        ctx.dispatch_srvdofunc(CASTER, BANE, 1, 23);
        trigger(ctx, 7);
        ctx.um(CASTER).set(stat::HITPOINTS, 1 << 8);
        ctx.um(CASTER).set(cstat::MANA, 0);
    });
    area.st.frame += 10;
    area.with_ctx(|ctx| {
        ctx.periodic_skills_callback(CASTER, ELDRITCH_BLAST, 1);
        let states = &ctx.u(TARGET).states;
        assert_eq!(states.lists[states.by_state(199).unwrap()].timeout, ctx.now() as i32 + 50);
        assert_eq!(ctx.u(TARGET).stat(stat::HITPOINTS), 96 << 8);
        assert_eq!(ctx.u(CASTER).stat(stat::HITPOINTS), 2 << 8);
        assert_eq!(ctx.u(CASTER).stat(cstat::MANA), 2 << 8);
    });
}

#[test]
fn classic_does_not_enable_native_event_functions() {
    let mut area = fixture();
    area.st.rules.native_d2r = false;
    area.with_ctx(|ctx| {
        assert!(!ctx.dispatch_srvdofunc(CASTER, ELDRITCH_BLAST, 1, 165));
        ctx.dispatch_srvdofunc(CASTER, BANE, 1, 23);
        assert_eq!(trigger(ctx, 7), 0);
        assert!(!ctx.u(TARGET).state(199));
    });
}

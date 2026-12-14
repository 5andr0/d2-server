//! Tests for basic player skills, weapon choice, scroll and book use and stack removal.

use super::*;

use super::inventory_moves::{equipped, loot_area, on_cursor, stored};
use super::summon::SummonEvent;
use super::summon_tests::class_area;
use crate::item::generate::{Item, mode as imode};
use crate::item::pickup::Status;
use crate::item::skill_use::Gear;
use crate::monster::damage::DamageHost;
use crate::monster::live::CombatEntry;
use super::skill_base::WorldSkillUse;

const CASTER: UnitId = 0;
const BARBARIAN: i32 = 4;
const SCROLL_OF_IDENTIFY: i32 = 217;
const BOOK_OF_IDENTIFY: i32 = 218;
const SCROLL_OF_TOWN_PORTAL: i32 = 219;
const BOOK_OF_TOWN_PORTAL: i32 = 220;

fn row(skill_id: i32) -> SkillRow {
    shared().rules.skills[skill_id as usize].clone()
}

fn queue(area: &Area) -> Vec<CombatEntry> {
    area.st.units[CASTER as usize].combat_queue.clone()
}

/// The installed rows the base skills dispatch on.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn base_skill_rows_name_their_functions() {
    let kick = row(skill::KICK);
    assert_eq!((kick.srvstfunc, kick.srvdofunc, kick.anim), (2, 2, 12), "Kick");
    let unsummon = row(skill::UNSUMMON);
    assert_eq!((unsummon.srvstfunc, unsummon.srvdofunc), (3, 4), "Unsummon");
    let lh = row(skill::LEFT_HAND_THROW);
    assert_eq!((lh.srvstfunc, lh.srvdofunc, lh.anim, lh.weapsel), (65, 5, 16, 1), "Left Hand Throw");
    for skill_id in [SCROLL_OF_IDENTIFY, BOOK_OF_IDENTIFY, SCROLL_OF_TOWN_PORTAL, BOOK_OF_TOWN_PORTAL] {
        assert_eq!(row(skill_id).srvdofunc, 113, "skill {skill_id}");
    }
}

/// Aim at empty ground in a field room with just the bow equipped.
fn bow_point_attack(code: &[u8; 4], left: bool, equip_bow: impl FnOnce(&mut Item)) -> Area {
    let mut client = archer_client(0xFFFF, 0).client;
    client.room = Some(0);
    client.level = 90;
    let game = Game { clients: vec![client], ..Default::default() };
    let archer = PlayerSpec { strength: 200, dexterity: 200, ..archer_spec() };
    let mut area = Area::new(monster_rules(1, [8; 3]), &game, &[archer], &[]);
    area.st.combat.level_id = 2;
    let mut loot = crate::item::ground::Loot::new(inventory_moves::loot_data(), inventory_moves::LOOT_SEED);
    inventory_moves::carry(&mut loot, code, |item| {
        equipped(4)(item);
        equip_bow(item);
    });
    area.st.loot = Some(loot);
    inventory_moves::install_arms(&mut area);
    area.select_skill(0, skill::ATTACK, left);
    area.player_skill_at_hand(&game, 0, left, 110, 100);
    area
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn point_attack_fires_equipment_magic_arrow_without_a_quiver() {
    use crate::item::{affix, drop::quality};

    let data = inventory_moves::loot_data();
    for (name, item_quality, level) in [
        ("Witherstring", quality::UNIQUE, 3),
        ("Wizendraw", quality::UNIQUE, 5),
        ("Whichwild String", quality::UNIQUE, 20),
        ("Widowmaker", quality::UNIQUE, 11),
        ("M'avina's Caster", quality::SET, 1),
    ] {
        let (rows, kind) = if item_quality == quality::SET { (&data.tables.sets, 4) } else { (&data.tables.uniques, 3) };
        let (index, row) = rows.iter().enumerate().find(|(_, r)| r.name == name.as_bytes()).unwrap();
        for left in [true, false] {
            let mut area = bow_point_attack(&row.code.to_le_bytes(), left, |item| {
                item.mods.clear();
                item.quality = item_quality;
                item.file_index = index as i32;
                affix::apply_affix_stats(&data.tables, item, kind, None);
            });
            let arms = &area.st.combat.arms[&CASTER];
            assert!(arms.other.is_none());
            assert_eq!(arms.weapon.as_ref().unwrap().stat(cstat::ITEM_MAGICARROW), level, "{name}");
            assert_eq!(area.st.units[0].stat(cstat::ITEM_MAGICARROW), level, "{name}");
            assert_eq!(area.st.units[0].mode, pmode::ATTACK1, "{name}, left={left}");
            assert!(area.st.combat.events.is_empty());
            let end = area.timers.pending_frame(TimerFamily::Player, &CASTER, EVENT_END_ANIM);
            assert!(end > area.st.frame as i32);
            while area.st.frame < end as u32 && area.st.combat.events.is_empty() {
                area.st.frame += 1;
                area.dispatch_timer_families(area.st.frame as i32, &[TimerFamily::Player]);
            }
            let combat = &area.st.combat;
            let [MissileEvent::Launch { guid, owner: CASTER, missile: 27, quantity: -1, aim: (110, 100), .. }] = combat.events.as_slice() else {
                panic!("{name}, left={left}: {:?}", combat.events);
            };
            let arrow = &combat.flights[guid];
            assert_eq!((arrow.skill, arrow.level), (skill::ATTACK, level), "{name}");
            assert!(combat.direct.is_empty());
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn point_attack_refuses_an_ordinary_bow_without_a_quiver() {
    let area = bow_point_attack(b"hbw ", true, |_| {});
    assert_eq!(area.st.units[0].stat(cstat::PIERCE_IDX), 1);
    assert_eq!(area.st.units[0].mode, pmode::NEUTRAL);
    assert!(!area.st.combat.ranged.contains(&CASTER));
    assert!(!area.st.combat.current_skill.contains_key(&CASTER));
    assert!(area.st.combat.events.is_empty());
}

/// Kick fails without a target and queues physical damage against a unit.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn kick_hits_a_unit_target_or_an_object() {
    let (mut area, zombies) = class_area(0, &[(skill::KICK, 1)], 20, &[(101, 100)]);
    let kick = row(skill::KICK);
    let mut fails = Vec::new();

    area.st.units[CASTER as usize].target = None;
    if area.with_ctx(|ctx| ctx.kick_start(CASTER, skill::KICK)) {
        fails.push("no target: the start succeeded".to_string());
    }

    area.st.units[CASTER as usize].target = Some(zombies[0]);
    if !area.with_ctx(|ctx| ctx.kick_start(CASTER, skill::KICK)) {
        fails.push("unit target: the start failed".to_string());
    }
    match queue(&area).as_slice() {
        [entry] => {
            let d = &entry.damage;
            let phys = kick.min_dam.wrapping_shl(kick.hit_shift as u32 & 31);
            if entry.target != zombies[0] || d.result_flags & !2 != 9 || d.hit_flags != 2 || d.hit_class != 1 || d.phys != phys {
                fails.push(format!("unit target entry: {entry:?}, phys {phys}"));
            }
        }
        other => fails.push(format!("unit target: queue {other:?}")),
    }

    area.st.units[CASTER as usize].target = None;
    area.st.combat.summon.object_target.insert(CASTER, 0x99);
    if !area.with_ctx(|ctx| ctx.kick_start(CASTER, skill::KICK)) {
        fails.push("object target: the start failed".to_string());
    }
    if queue(&area).len() != 1 {
        fails.push(format!("object target: queue {:?}", queue(&area)));
    }
    assert!(fails.is_empty(), "{fails:#?}");
}

/// Every player knows Kick. A trapped chest becomes its target when the current mode yields.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn trap_chest_starts_the_kick_mode() {
    let mut fails = Vec::new();
    let (mut area, _) = class_area(0, &[(skill::KICK, 1)], 20, &[]);
    area.st.units[CASTER as usize].mode = pmode::NEUTRAL;
    area.with_ctx(|ctx| ctx.kick_object(0, 0x99, (103, 100)));
    let u = &area.st.units[CASTER as usize];
    if u.mode != pmode::KICK || area.st.combat.current_skill.get(&CASTER) != Some(&skill::KICK) {
        fails.push(format!("neutral: mode {} skill {:?}", u.mode, area.st.combat.current_skill.get(&CASTER)));
    }
    if area.st.combat.summon.object_target.get(&CASTER) != Some(&0x99) || area.st.combat.sorc.cursor.get(&CASTER) != Some(&(103, 100)) {
        fails.push(format!("object target {:?}", area.st.combat.summon.object_target.get(&CASTER)));
    }

    // Without an end timer the interrupt window ends at frame five.
    for (frame, expected, expected_skill) in [(5, pmode::KICK, Some(skill::KICK)), (6, pmode::ATTACK1, None)] {
        let (mut area, _) = class_area(0, &[], 20, &[]);
        area.st.frame = frame;
        area.st.units[CASTER as usize].mode = pmode::ATTACK1;
        area.with_ctx(|ctx| ctx.kick_object(0, 0x99, (103, 100)));
        let mode = area.st.units[CASTER as usize].mode;
        let skill = area.st.combat.current_skill.get(&CASTER).copied();
        if (mode, skill) != (expected, expected_skill) {
            fails.push(format!("attack at frame {frame}: mode {mode} skill {skill:?}"));
        }
    }

    assert!(fails.is_empty(), "{fails:#?}");
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn trap_chest_kick_interrupts_an_attack_but_cannot_restart_a_kick() {
    use crate::item::walk::{WalkAction, WalkRequest};

    let (mut area, targets) = class_area(0, &[], 20, &[(102, 100)]);
    area.st.frame = 50;
    area.with_ctx(|ctx| ctx.melee_attack1(CASTER, targets[0]));
    assert_eq!(area.st.units[CASTER as usize].mode, pmode::ATTACK1);
    let end = |area: &Area| area.timers.pending_frame(TimerFamily::Player, &CASTER, EVENT_END_ANIM);
    assert!(end(&area) > area.st.frame as i32);

    let order = WalkRequest {
        client: 0,
        unit_type: UNIT_MONSTER as u8,
        guid: area.st.units[targets[0] as usize].guid,
        action: WalkAction::Skill { id: skill::ATTACK, left: true },
    };
    area.st.pending_interacts.insert(0, order);
    area.with_ctx(|ctx| ctx.kick_object(0, 0x99, (103, 100)));
    assert_eq!(area.st.units[CASTER as usize].mode, pmode::KICK);
    assert_eq!(area.st.combat.current_skill[&CASTER], skill::KICK);
    assert!(!area.st.pending_interacts.contains_key(&0));

    // A second barrel changes the target, but Kick lacks the interrupt flag.
    let kick_end = end(&area);
    area.st.frame += 1;
    assert!(kick_end > area.st.frame as i32);
    area.st.pending_interacts.insert(0, order);
    area.with_ctx(|ctx| ctx.kick_object(0, 0x9a, (100, 103)));
    assert_eq!(area.st.combat.summon.object_target[&CASTER], 0x9a);
    assert_eq!(area.st.pending_interacts[&0], order);
    assert_eq!(end(&area), kick_end);
}

fn area_with_clay_golem() -> (Area, UnitId, UnitId) {
    let mut levels: Vec<(i32, i32)> = (66..=95).map(|s| (s, 1)).collect();
    levels.push((skill::UNSUMMON, 1));
    let (mut area, zombies) = class_area(2, &levels, 20, &[(130, 100)]);
    area.st.units[CASTER as usize].target = None;
    area.st.combat.sorc.cursor.insert(CASTER, (97, 100));
    assert!(area.with_ctx(|ctx| ctx.nec_start(CASTER, 75, 1)), "Clay Golem start");
    area.with_ctx(|ctx| ctx.nec_do(CASTER, 75, 1));
    let golem_class = row(75).summon;
    let golem = area
        .st
        .combat
        .summon
        .log
        .iter()
        .find_map(|e| if let SummonEvent::Spawn { class, unit, .. } = e { (*class == golem_class).then_some(*unit) } else { None })
        .expect("clay golem");
    (area, golem, zombies[0])
}

/// Unsummon records an eligible owned pet before removing it and notifying the owner.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn unsummon_removes_an_owned_pet() {
    let (mut area, golem, zombie) = area_with_clay_golem();
    let guid = area.st.units[golem as usize].guid;
    let pet_type = area.st.combat.summon.owners_pet_type(CASTER, guid);
    let flags = area.with_ctx(|ctx| ctx.summon_rules().unwrap().pet_types[pet_type as usize].flags);
    assert!(pet_type > 0 && flags & 8 != 0, "the golem's pet type {pet_type} flags {flags:#x}");

    let mut fails = Vec::new();
    let start = |area: &mut Area| area.with_ctx(|ctx| ctx.unsummon_start(CASTER));
    area.st.combat.current_skill.insert(CASTER, skill::UNSUMMON);
    area.st.units[CASTER as usize].target = Some(zombie);
    if start(&mut area) {
        fails.push("an unowned monster".to_string());
    }
    area.st.units[CASTER as usize].target = Some(golem);
    area.st.combat.current_skill.remove(&CASTER);
    if start(&mut area) {
        fails.push("no current skill".to_string());
    }
    area.st.combat.current_skill.insert(CASTER, skill::UNSUMMON);
    if !start(&mut area) {
        fails.push("the golem".to_string());
    }
    if area.st.combat.skill_params.get(&CASTER).map(|p| p[0]) != Some(guid as i32) {
        fails.push(format!("parameter 1 {:?}", area.st.combat.skill_params.get(&CASTER)));
    }
    let log = area.st.combat.summon.log.len();
    if !area.with_ctx(|ctx| ctx.dispatch_srvdofunc(CASTER, skill::UNSUMMON, 1, 4)) {
        fails.push("do 4 failed".to_string());
    }
    if area.st.combat.summon.owners_pet_type(CASTER, guid) != 0 {
        fails.push("the golem stays listed".to_string());
    }
    let removed = area.st.combat.summon.log[log..].iter().any(|e| matches!(e, SummonEvent::Pet { action: 0, guid: g, .. } if *g == guid));
    if !removed {
        fails.push(format!("no 0x7A removal: {:?}", &area.st.combat.summon.log[log..]));
    }
    assert!(fails.is_empty(), "{fails:#?}");
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn unsummon_retries_send_idle_only_while_the_target_is_registered() {
    let (mut area, golem, zombie) = area_with_clay_golem();
    let mut game = Game { clients: vec![placed_archer(), observer_client(0xFFFF).client], ..Default::default() };
    game.clients[1].room = Some(1);
    let other = area.add_player(&game, &observer_spec(), &[(cstat::MANA, 50_000)]);
    area.st.combat.arms.insert(other, ctables::arms(&shared().anim, 4, None, None));
    for player in [CASTER, other] {
        area.st.combat.left_skill.insert(player, skill::UNSUMMON);
        area.st.combat.right_skill.insert(player, skill::UNSUMMON);
    }
    let guid = area.st.units[golem as usize].guid;
    let ordinary = area.st.units[zombie as usize].guid;
    area.with_ctx(|ctx| {
        assert!(ctx.player_attack_hand(0, 0x0D, UNIT_MONSTER, guid).is_none());
        assert_eq!(ctx.st.combat.skill_params[&CASTER][0], guid as i32);
        ctx.player_mode_event(CASTER, 1, 0);
        ctx.player_end_anim(CASTER);
        assert!(ctx.u(golem).dead());
        assert_eq!(ctx.st.combat.summon.owners_pet_type(CASTER, guid), 0);
        ctx.um(golem).mode = mode::DEAD;
    });

    let log = area.st.combat.summon.log.len();
    for (client, player) in [(1, other), (0, CASTER)] {
        for opcode in [0x0D, 0x0E, 0x06, 0x07] {
            for target in [ordinary, guid] {
                area.clear_update_data();
                let mana = area.st.units[player as usize].stat(cstat::MANA);
                assert!(area.with_ctx(|ctx| ctx.player_attack_hand(client, opcode, UNIT_MONSTER, target)).is_none());
                let unit = &area.st.units[player as usize];
                assert_eq!(unit.mode, pmode::NEUTRAL);
                assert_eq!(unit.target, None);
                assert_eq!(unit.stat(cstat::MANA), mana);
                assert!(!area.st.combat.current_skill.contains_key(&player));
                assert!(!area.st.combat.skill_params.contains_key(&player));
                assert_eq!(area.st.combat.summon.log.len(), log);
                assert_eq!(area.st.combat.summon.owners_pet_type(player, guid), 0);
                let idle = player_mode_packet(unit.guid, 7, unit.pos, 0, unit.stat(stat::HITPOINTS), unit.stat(stat::MAXHP));
                assert!(player_parts(&area.st, &game, client, unit).mode.is_empty());
                assert_eq!(player_parts(&area.st, &game, 1 - client, unit).mode, [idle]);
            }
        }
    }
    assert!(!area.st.units[zombie as usize].dead());
    area.clear_update_data();
    area.st.combat.summon.freed.insert(golem);
    let pierce = area.st.units[CASTER as usize].stat(cstat::PIERCE_IDX);
    assert!(area.with_ctx(|ctx| ctx.player_attack_hand(0, 0x0D, UNIT_MONSTER, guid)).is_none());
    let caster = &area.st.units[CASTER as usize];
    assert_eq!(caster.stat(cstat::PIERCE_IDX), pierce);
    assert!(!caster.do_update);
    assert_eq!(area.st.combat.summon.log.len(), log);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn unsummon_corpse_retirement_queues_once_before_next_pong_for_both_players() {
    use super::amazon_summons::take_packets;
    use crate::monster::live::inactive::SaveRules;

    let (mut area, golem, _) = area_with_clay_golem();
    let mut game = Game { clients: vec![placed_archer(), observer_client(0xFFFF).client], ..Default::default() };
    game.clients[1].room = Some(1);
    area.add_player(&game, &observer_spec(), &[]);
    let guid = area.monster_guid(golem);
    area.st.combat.right_skill.insert(CASTER, skill::UNSUMMON);
    area.with_ctx(|ctx| {
        assert!(ctx.player_attack_hand(0, 0x0D, UNIT_MONSTER, guid).is_none());
        ctx.player_mode_event(CASTER, 1, 0);
        ctx.player_end_anim(CASTER);
        assert!(ctx.u(golem).dead());
        assert_eq!(ctx.st.combat.summon.owners_pet_type(CASTER, guid), 0);
        ctx.um(golem).mode = mode::DEAD;
    });
    // Both players have left the corpse's room. The cast notifications already went out.
    area.st.units[golem as usize].room = Some(2);
    area.st.combat.direct.clear();
    let retire = |area: &mut Area, _: u32| {
        let rules = SaveRules { save_monsters: true, restore: 1 };
        for id in area.room_monsters(2) {
            assert!(area.save_or_free_monster(id, &rules, &mut || 0).is_none());
        }
    };
    game.frame = 12;
    area.with_room_retirement(&mut game, retire);
    assert_eq!(area.monster_room(golem), None);
    assert!(area.st.combat.direct.is_empty());
    game.frame += 1;
    let pong = crate::session::pong().encode();
    for client in 0..2 {
        game.clients[client].queue_packet(&pong);
        assert_eq!(take_packets(&mut game, client), [super::summon::pet_packet(0, 0, 0, 0, guid), pong.clone()]);
    }
    game.frame = 24;
    area.with_room_retirement(&mut game, retire);
    assert!(area.st.combat.direct.is_empty());
    for client in 0..2 {
        assert!(take_packets(&mut game, client).is_empty());
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn unsummon_filters_a_dead_monster_even_if_still_listed() {
    let (mut area, golem, _) = area_with_clay_golem();
    area.clear_update_data();
    area.with_ctx(|ctx| {
        let guid = ctx.u(golem).guid;
        ctx.um(golem).mode = mode::DEAD;
        ctx.st.combat.right_skill.insert(CASTER, skill::UNSUMMON);
        assert!(ctx.player_attack_hand(0, 0x0D, UNIT_MONSTER, guid).is_none());
        assert!(ctx.u(CASTER).do_update);
        assert_eq!(ctx.u(CASTER).mode, pmode::NEUTRAL);
        assert!(!ctx.st.combat.current_skill.contains_key(&CASTER));
        assert_eq!(ctx.st.combat.summon.owners_pet_type(CASTER, guid), row(75).pettype);
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn unsummon_requires_the_casters_own_eligible_pet() {
    let (mut area, units) = class_area(2, &[], 20, &[(104, 100), (106, 100), (108, 100)]);
    let mut game = Game { clients: vec![placed_archer(), observer_client(0xFFFF).client], ..Default::default() };
    game.clients[1].room = Some(1);
    let other = area.add_player(&game, &observer_spec(), &[]);
    let (foreign, hireling, unlisted) = (units[0], units[1], units[2]);
    area.with_ctx(|ctx| {
        ctx.assign_minion_owner(foreign, Some(other), false, false);
        ctx.resummon_pet(other, Some(foreign), row(75).pettype, 1);
        ctx.assign_minion_owner(hireling, Some(CASTER), false, false);
        ctx.resummon_pet(CASTER, Some(hireling), merc_load::PETTYPE_HIREABLE as i32, 1);
        ctx.assign_minion_owner(unlisted, Some(CASTER), false, false);
        assert_eq!(ctx.st.combat.summon.owners_pet_type(other, ctx.u(foreign).guid), row(75).pettype);
        assert_eq!(ctx.st.combat.summon.owners_pet_type(CASTER, ctx.u(hireling).guid), merc_load::PETTYPE_HIREABLE as i32);
        let before = ctx.st.combat.summon.log.len();
        ctx.st.combat.right_skill.insert(CASTER, skill::UNSUMMON);
        for target in [other, foreign, hireling, unlisted] {
            let (kind, guid) = (ctx.u(target).kind, ctx.u(target).guid);
            assert!(ctx.player_attack_hand(0, 0x0D, kind, guid).is_none());
            assert_eq!(ctx.u(CASTER).mode, pmode::NEUTRAL);
            assert_eq!(ctx.u(CASTER).target, None);
            assert!(!ctx.st.combat.current_skill.contains_key(&CASTER));
            assert!(!ctx.st.combat.skill_params.contains_key(&CASTER));
            assert!(!ctx.u(target).dead());
        }
        assert!(!ctx.remove_pet_by_skill_param(CASTER));
        ctx.st.combat.current_skill.insert(CASTER, skill::UNSUMMON);
        assert!(!ctx.unsummon_start(CASTER));
        // A list entry alone cannot authorize a pet whose AI owner has changed.
        ctx.assign_minion_owner(foreign, Some(CASTER), false, false);
        ctx.um(other).target = Some(foreign);
        ctx.st.combat.current_skill.insert(other, skill::UNSUMMON);
        assert!(!ctx.unsummon_start(other));
        assert_eq!(ctx.st.combat.summon.log.len(), before);
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn unsummon_keeps_the_selected_revive_guid_until_the_cast_marker() {
    let (mut area, pets) = class_area(2, &[(95, 3)], 20, &[(104, 100), (106, 100), (108, 100)]);
    area.with_ctx(|ctx| {
        for &pet in &pets {
            ctx.kill_monster_by(pet, Some(CASTER), false);
            ctx.um(pet).mode = mode::DEAD;
            ctx.um(CASTER).target = Some(pet);
            assert!(ctx.nec_start(CASTER, 95, 3));
            ctx.nec_do(CASTER, 95, 3);
            assert!(ctx.u(pet).state(summon::STATE_REVIVE));
        }
        let (sibling, selected, expiring) = (pets[0], pets[1], pets[2]);
        let (keep, guid, expired) = (ctx.u(sibling).guid, ctx.u(selected).guid, ctx.u(expiring).guid);
        let ty = ctx.summon_pet_type(95) as usize;
        assert_eq!(ctx.st.combat.summon.pets[&CASTER][ty].pets, [keep, guid, expired]);
        ctx.st.combat.right_skill.insert(CASTER, skill::UNSUMMON);
        assert!(ctx.player_attack_hand(0, 0x0D, UNIT_MONSTER, guid).is_none());
        assert_eq!(ctx.u(CASTER).mode, pmode::CAST);
        assert_eq!(ctx.st.combat.skill_params[&CASTER][0], guid as i32);
        assert!(!ctx.u(selected).dead());
        ctx.um(CASTER).target = Some(sibling);
        ctx.player_mode_event(CASTER, 1, 0);
        assert!(ctx.u(selected).dead());
        assert!(!ctx.u(sibling).dead());
        assert_eq!(ctx.st.combat.summon.pets[&CASTER][ty].pets, [keep, expired]);
        ctx.player_end_anim(CASTER);
        assert_eq!(ctx.u(CASTER).target, None);
        assert!(!ctx.st.combat.skill_params.contains_key(&CASTER));

        // A pet can expire after the click. The corpse still resolves by GUID, so
        // the kill handler and final notification run without a second unlink.
        assert!(ctx.player_attack_hand(0, 0x0D, UNIT_MONSTER, expired).is_none());
        assert_eq!(ctx.st.combat.skill_params[&CASTER][0], expired as i32);
        ctx.handle_minion_death(expiring);
        assert!(ctx.u(expiring).dead());
        let before = ctx.st.combat.summon.log.len();
        ctx.um(CASTER).target = None;
        ctx.player_mode_event(CASTER, 1, 0);
        let removed: Vec<_> = ctx.st.combat.summon.log[before..].iter().filter_map(|event| match event {
            SummonEvent::Pet { action: 0, guid, .. } => Some(*guid),
            _ => None,
        }).collect();
        assert_eq!(removed, [expired, expired]);
        assert_eq!(ctx.st.combat.summon.pets[&CASTER][ty].pets, [keep]);
        assert!(!ctx.u(sibling).dead());
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn unsummon_broadcasts_the_golem_removal_once_per_stage_over_tcp() {
    use super::summon_tests::{Step, casts, no_arms, session};
    use d2_gs::{d2gs_messages::ServerMessage, skill_casts::CastPacket};

    // The encounter allocates the first summon immediately after the fixture zombie.
    let golem = ZOMBIE_GUID + 1;
    let dismiss = Step::Unit(skill::UNSUMMON as u16, golem);
    let steps = [Step::At(75, 97, 100), dismiss, dismiss, Step::Unit(skill::UNSUMMON as u16, u32::MAX)];
    let run = session(2, b"Keeper", &steps, &[(ZOMBIE_GUID, 135, 100)], 400, Vec::new(), no_arms);
    for (who, stream) in [("owner", &run.caster), ("observer", &run.observer), ("idle", &run.idle)] {
        let mut updates = Vec::new();
        let mut targets = Vec::new();
        for packet in stream {
            match ServerMessage::decode(packet) {
                Ok(ServerMessage::PetUpdate(p)) => updates.push((p.add, p.pet_type, p.monstats, p.owner_id, p.pet_id)),
                Ok(ServerMessage::Cast(CastPacket::OnUnit { unit_type: 0, unit_id: ARCHER_GUID, skill: 3, target_type: 1, target_id, .. })) => {
                    targets.push(target_id);
                }
                _ => {}
            }
        }
        // Unlink, kill and final notification each broadcast the same GUID. A fresh
        // click on the dead pet or a missing GUID cannot start another cast.
        let remove = (0, 0, 0, 0, golem);
        assert_eq!(updates, [(1, 3, row(75).summon as u16, ARCHER_GUID, golem), remove, remove, remove], "{who}");
        assert_eq!(casts(stream, skill::UNSUMMON as u16), usize::from(who != "owner"), "{who}");
        if who == "owner" {
            assert!(targets.is_empty());
        } else {
            assert_eq!(targets, [golem], "{who}");
        }
    }
}

fn set_quantity(item: &mut Item, quantity: i32) {
    item.set(cstat::QUANTITY, quantity);
}

/// A hand axe on the right arm and a stack of 20 throwing axes on the left, `class` the player.
fn dual_axes(class: i32, left: fn(&mut Item)) -> (Area, Vec<u32>) {
    let (mut area, guids) = loot_area(&[(b"hax ", |i| equipped(4)(i)), (b"tax ", left)]);
    area.st.units[CASTER as usize].class = class;
    area.st.units[CASTER as usize].class_id = class;
    area.st.units[CASTER as usize].target = None;
    area.st.combat.sorc.cursor.insert(CASTER, (110, 100));
    (area, guids)
}

fn left_axes(item: &mut Item) {
    equipped(5)(item);
    set_quantity(item, 20);
}

/// Weapon selection uses the equipped arm, other arm, hit toggle, sequence frame or neither.
/// Without a skill or dual wield capability, use the equipped weapon.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn active_weapon_follows_the_skill_weapsel() {
    let (area, g) = dual_axes(BARBARIAN, left_axes);
    let (hand_axe, axes) = (g[0], g[1]);
    let loot = area.st.loot.as_ref().unwrap();
    let inventory = loot.inventories.iter().find(|i| i.client == 0).unwrap();
    let guid = |item: Option<&Item>| item.map(|i| i.guid);
    let mut fails = Vec::new();
    let barbarian = Gear::of(&loot.data.tables, inventory, BARBARIAN);
    if guid(barbarian.find_worn_item_by_type(5)) != Some(hand_axe) || guid(barbarian.find_worn_item_by_type(6)) != Some(axes) {
        fails.push("worn item kinds 5 and 6".to_string());
    }
    let cases: [(Option<i32>, bool, i32, Option<u32>); 8] = [
        (None, false, 0, Some(hand_axe)),
        (Some(0), false, 0, Some(hand_axe)),
        (Some(1), false, 0, Some(axes)),
        (Some(2), false, 0, Some(hand_axe)),
        (Some(2), true, 0, Some(axes)),
        (Some(3), false, 0, Some(hand_axe)),
        (Some(3), false, 1, Some(axes)),
        (Some(4), false, 0, None),
    ];
    for (weapsel, flag, seq, want) in cases {
        let got = guid(barbarian.active_weapon_for_skill(weapsel, flag, seq));
        if got != want {
            fails.push(format!("weapsel {weapsel:?} flag {flag} seq {seq}: {got:?}, want {want:?}"));
        }
    }
    let amazon = Gear::of(&loot.data.tables, inventory, 0);
    if guid(amazon.active_weapon_for_skill(Some(1), false, 0)) != Some(hand_axe) {
        fails.push("an Amazon uses the equipped weapon".to_string());
    }
    assert!(fails.is_empty(), "{fails:#?}");
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn queued_melee_hit_combines_the_selected_weapon_and_element() {
    let strike = |mut area: Area, hit_class| {
        area.st.units[0].pos = (101, 100);
        area.st.units[0].room = area.st.units[1].room;
        area.st.units[1].set(stat::HITPOINTS, 1000 << 8);
        let damage = Damage { result_flags: 1, ltng: 256, dmg_total: 256, hit_class, ..Damage::default() };
        area.st.units[0].combat_queue.push(CombatEntry { target: 1, damage });
        area.with_ctx(|ctx| ctx.process_combat_queue_entry(CASTER, 1));
        area.st.units[1].last_hit_class
    };
    let javelin = || {
        let (mut area, _) = loot_area(&[(b"jav ", |item| {
            equipped(4)(item);
            set_quantity(item, 20);
        })]);
        area.st.combat.current_skill.insert(CASTER, 34);
        area
    };
    assert_eq!(strike(javelin(), 0), 0x46);
    assert_eq!(strike(javelin(), 0xD), 0x4D, "preserve an explicit hit class");
    assert_eq!(strike(loot_area(&[]).0, 0), 0x41, "unarmed");

    // A nonzero even frame selects the secondary weapon for the hit class.
    let (mut area, ids) = loot_area(&[(b"hax ", |i| equipped(4)(i)), (b"jav ", left_axes)]);
    area.st.units[0].class = BARBARIAN;
    area.st.units[0].class_id = BARBARIAN;
    area.st.loot.as_mut().unwrap().inventory(0).primary_weapon = Some(ids[0]);
    let rows = std::sync::Arc::make_mut(&mut area.st.combat.rules.as_mut().unwrap().skills);
    rows[skill::ATTACK as usize].weapsel = 3;
    area.st.combat.current_skill.insert(CASTER, skill::ATTACK);
    area.st.combat.seq_data.insert(CASTER, 4);
    assert_eq!(area.with_ctx(|ctx| ctx.active_weapon_guid(CASTER)), Some(ids[0]));
    assert_eq!(strike(area, 0), 0x46);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn dual_swing_alternates_only_eligible_attacks() {
    let (mut area, _) = dual_axes(BARBARIAN, left_axes);
    let attack = |area: &mut Area, left| area.with_ctx(|ctx| ctx.cast_usability_hand(CASTER, left, skill::ATTACK));
    assert_eq!(attack(&mut area, true), Ok(skill::LEFT_HAND_SWING));
    for flag in [crate::item::body::FLAG_BROKEN, crate::item::generate::flag::DISABLED] {
        area.st.loot.as_mut().unwrap().inventory(0).items[1].flags |= flag;
        assert_eq!(attack(&mut area, true), Ok(skill::ATTACK));
        area.st.loot.as_mut().unwrap().inventory(0).items[1].flags &= !flag;
    }
    assert_eq!(attack(&mut area, false), Ok(skill::ATTACK));
    assert_eq!(attack(&mut area, false), Ok(skill::LEFT_HAND_SWING));
    let (mut amazon, _) = dual_axes(0, left_axes);
    assert_eq!(attack(&mut amazon, true), Ok(skill::ATTACK));
    for code in [b"buc ", b"gps "] {
        let (mut area, _) = loot_area(&[(b"hax ", |i| equipped(4)(i)), (code, |i| equipped(5)(i))]);
        area.st.units[0].class_id = BARBARIAN;
        assert!(!area.with_ctx(|ctx| ctx.gear_of(CASTER).unwrap().can_dual_swing()));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn melee_arrival_keeps_the_selected_swing_without_a_second_click() {
    let (mut area, guids) = dual_axes(BARBARIAN, left_axes);
    let mut game = Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() };
    game.clients[0].class = BARBARIAN as u8;
    game.clients[0].room = Some(1);
    item_bridge::sync_arms(&mut area.st, CASTER);
    area.st.units[1].pos = (110, 100);
    let order = area.player_attack_hand(&game, 0, 0x06, UNIT_MONSTER, ZOMBIE_GUID).unwrap();
    assert!(!area.st.combat.current_skill.contains_key(&CASTER));
    area.st.units[1].pos = (102, 100);
    area.st.combat.left_skill.insert(CASTER, skill::THROW);
    area.retry_interact(&mut game, order);
    area.with_ctx(|ctx| {
        assert_eq!(ctx.st.combat.current_skill[&CASTER], skill::LEFT_HAND_SWING);
        assert_eq!(DamageHost::active_weapon(ctx, CASTER), Some(guids[1]));
        assert_eq!(ctx.u(CASTER).stat(cstat::PIERCE_IDX), 1);
        ctx.player_end_anim(CASTER);
        assert_eq!(ctx.cast_usability_hand(CASTER, true, skill::ATTACK), Ok(skill::ATTACK));
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn left_hand_swing_uses_the_class_mode_and_resolves_at_the_marker() {
    for (class, mode, code) in [(BARBARIAN, pmode::SKILL3, b"hax "), (6, pmode::SKILL4, b"ktr ")] {
        let (mut area, g) = loot_area(&[(code, |i| equipped(4)(i)), (code, |i| equipped(5)(i))]);
        let u = &mut area.st.units[0];
        u.class = class;
        u.class_id = class;
        u.mode = pmode::NEUTRAL;
        area.st.loot.as_mut().unwrap().inventory(0).items[1].set(cstat::MINDAMAGE, 4);
        item_bridge::sync_arms(&mut area.st, CASTER);
        crate::item::stats::sync_player(&mut area.st, CASTER, 0);
        area.st.units[1].set(stat::HITPOINTS, 1000 << 8);
        area.with_ctx(|ctx| {
            ctx.player_attack_hand(0, 0x06, UNIT_MONSTER, ZOMBIE_GUID);
            assert_eq!(ctx.u(CASTER).mode, mode);
            assert_eq!(ctx.st.combat.current_skill[&CASTER], skill::LEFT_HAND_SWING);
            assert_eq!(DamageHost::active_weapon(ctx, CASTER), Some(g[1]));
            assert!(!ctx.st.combat.do_done.contains(&CASTER));
            ctx.player_mode_event(CASTER, 1, 0);
            assert!(ctx.st.combat.do_done.contains(&CASTER));
            assert!(ctx.u(CASTER).combat_queue.is_empty());
            assert_eq!(ctx.u(CASTER).item_stats[&(cstat::MINDAMAGE << 16)], 4);
            ctx.player_end_anim(CASTER);
            ctx.player_attack_hand(0, 0x06, UNIT_MONSTER, ZOMBIE_GUID);
            assert_eq!(ctx.u(CASTER).mode, pmode::ATTACK1);
            assert_eq!(DamageHost::active_weapon(ctx, CASTER), Some(g[0]));
        });
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn dual_wield_damage_switches_and_restores_attached_weapon_stats() {
    let (mut area, g) = loot_area(&[(b"ssd ", |i| equipped(4)(i)), (b"hax ", |i| equipped(5)(i))]);
    let u = &mut area.st.units[0];
    u.class = BARBARIAN;
    u.class_id = BARBARIAN;
    u.set(layer(28, cstat::ITEM_BONUS), 41);
    u.set(layer(30, cstat::ITEM_BONUS), 23);
    let inventory = area.st.loot.as_mut().unwrap().inventory(0);
    // The primary is on the left, so the off-hand swing must use the right arm.
    inventory.primary_weapon = Some(g[1]);
    inventory.items[0].set(cstat::MINDAMAGE, 11);
    inventory.items[1].set(cstat::MINDAMAGE, 7);
    inventory.items[0].set(stat::STRENGTH, 3);
    crate::item::stats::sync_player(&mut area.st, CASTER, 0);
    let baseline = area.st.units[0].item_stats.clone();
    let strength = area.st.units[0].stat(stat::STRENGTH);
    let min = |ctx: &Ctx<'_>| ctx.u(CASTER).item_stats[&(cstat::MINDAMAGE << 16)];
    area.with_ctx(|ctx| {
        assert_eq!(min(ctx), 7);
        ctx.st.combat.current_skill.insert(CASTER, skill::LEFT_HAND_SWING);
        assert_eq!(DamageHost::active_weapon(ctx, CASTER), Some(g[0]));
        assert_eq!(HitHost::active_weapon_tohit_bonus(ctx, CASTER), Some(23));
        for reset in [0, 1] {
            ctx.recalc_dual_wield_weapon_stats(CASTER, reset);
            assert_eq!(min(ctx), 11);
            assert_eq!(ctx.u(CASTER).stat(stat::STRENGTH), strength);
            ctx.apply_equipped_weapon_stats(CASTER, reset);
            assert_eq!(min(ctx), if reset == 0 { 11 } else { 7 });
        }
        assert_eq!(ctx.u(CASTER).item_stats, baseline);
        ctx.st.combat.current_skill.insert(CASTER, skill::ATTACK);
        assert_eq!(DamageHost::active_weapon(ctx, CASTER), Some(g[1]));
        assert_eq!(HitHost::active_weapon_tohit_bonus(ctx, CASTER), Some(41));
        // Without a reset, selecting no weapon reactivates the primary without clearing the other.
        ctx.st.combat.current_skill.insert(CASTER, skill::LEFT_HAND_SWING);
        ctx.recalc_dual_wield_weapon_stats(CASTER, 0);
        let rows = std::sync::Arc::make_mut(&mut ctx.st.combat.rules.as_mut().unwrap().skills);
        rows[skill::KICK as usize].weapsel = 4;
        ctx.st.combat.current_skill.insert(CASTER, skill::KICK);
        assert_eq!(DamageHost::active_weapon(ctx, CASTER), None);
        ctx.recalc_dual_wield_weapon_stats(CASTER, 0);
        assert_eq!(min(ctx), 18);
        ctx.recalc_dual_wield_weapon_stats(CASTER, 1);
        assert_eq!(min(ctx), 7);
    });
    assert_eq!(area.st.loot.as_mut().unwrap().inventory(0).primary_weapon, Some(g[1]));
}

/// Left Hand Throw requires a throwable off-hand item and consumes ammunition on launch.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn left_hand_throw_throws_the_other_arm() {
    let mut fails = Vec::new();
    let quantity = |area: &Area| area.st.combat.arms[&CASTER].other.as_ref().map(|o| o.stat(cstat::QUANTITY));

    let (mut area, g) = dual_axes(BARBARIAN, left_axes);
    area.st.combat.current_skill.insert(CASTER, skill::LEFT_HAND_THROW);
    if area.with_ctx(|ctx| ctx.active_weapon_guid(CASTER)) != Some(g[1]) {
        fails.push("barbarian: the active weapon is not the left stack".to_string());
    }
    let flights = area.st.combat.flights.len();
    if !area.with_ctx(|ctx| ctx.left_hand_throw(CASTER, skill::LEFT_HAND_THROW, 1)) {
        fails.push("barbarian: do 5 failed".to_string());
    }
    if !area.st.combat.do_done.contains(&CASTER) || area.st.combat.flights.len() != flights + 1 || quantity(&area) != Some(19) {
        fails.push(format!("barbarian: flights {} quantity {:?}", area.st.combat.flights.len() - flights, quantity(&area)));
    }

    let (mut area, _) = dual_axes(0, left_axes);
    area.st.combat.current_skill.insert(CASTER, skill::LEFT_HAND_THROW);
    let flights = area.st.combat.flights.len();
    if !area.with_ctx(|ctx| ctx.left_hand_throw(CASTER, skill::LEFT_HAND_THROW, 1)) {
        fails.push("amazon: do 5 failed".to_string());
    }
    if area.st.combat.flights.len() != flights || quantity(&area) != Some(20) {
        fails.push(format!("amazon: flights {} quantity {:?}", area.st.combat.flights.len() - flights, quantity(&area)));
    }

    let (mut area, _) = loot_area(&[(b"hax ", |i| equipped(4)(i)), (b"buc ", |i| equipped(5)(i))]);
    area.st.units[CASTER as usize].class = BARBARIAN;
    area.st.units[CASTER as usize].class_id = BARBARIAN;
    area.st.combat.sorc.cursor.insert(CASTER, (110, 100));
    area.st.combat.current_skill.insert(CASTER, skill::LEFT_HAND_THROW);
    if area.with_ctx(|ctx| ctx.left_hand_throw(CASTER, skill::LEFT_HAND_THROW, 1)) || area.st.combat.do_done.contains(&CASTER) {
        fails.push("shield: the do ran".to_string());
    }
    assert!(fails.is_empty(), "{fails:#?}");
}

/// The observer sees the point cast at startup. The action marker spends one axe, reports
/// quantity before the durability refill to the owner, and launches with the remaining count.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn left_hand_throw_reports_the_spent_stack_only_to_its_owner() {
    use d2_gs::d2gs_messages::{ServerOwnerLayout, s2c};

    let (mut area, ids) = loot_area(&[
        (b"tax ", |item| {
            equipped(4)(item);
            set_quantity(item, 12);
        }),
        (b"tax ", |item| {
            left_axes(item);
            item.set(cstat::DURABILITY, 1);
        }),
    ]);
    let caster = &mut area.st.units[CASTER as usize];
    caster.class = BARBARIAN;
    caster.class_id = BARBARIAN;
    caster.set(stat::STRENGTH, 30);
    caster.set(stat::DEXTERITY, 50);
    item_bridge::sync_arms(&mut area.st, CASTER);
    let mut game = Game { clients: vec![archer_client(0xFFFF, 0).client, observer_client(0xFFFF).client], ..Default::default() };
    game.clients[0].class = BARBARIAN as u8;
    for client in &mut game.clients {
        client.room = Some(1);
    }
    area.add_player(&game, &observer_spec(), &[]);
    let left = area.st.combat.arms[&CASTER].other.as_ref().unwrap();
    let missile = left.profile.missile_type as usize;
    let max = left.stat(cstat::MAXDURABILITY);
    assert!(max > 1);
    area.select_skill(0, skill::LEFT_HAND_THROW, true);
    area.player_skill_at(&game, 0, 110, 100);
    let caster = &area.st.units[CASTER as usize];
    assert_eq!(caster.mode, pmode::SKILL4);
    assert!(player_parts(&area.st, &game, 0, caster).mode.is_empty());
    let cast = ServerOwnerLayout::SkillAtPoint(s2c::SkillAtPoint {
        unit_type: UNIT_PLAYER as u8,
        unit_id: caster.guid,
        skill: skill::LEFT_HAND_THROW as u32,
        level: 1,
        x: 110,
        y: 100,
        item_effect: 0,
    });
    assert_eq!(player_parts(&area.st, &game, 1, caster).mode, [cast.encode()]);
    assert!(area.st.combat.events.is_empty(), "the cast started a missile before the action marker");

    let end = area.timers.pending_frame(TimerFamily::Player, &CASTER, EVENT_END_ANIM);
    assert!(end > area.st.frame as i32);
    while area.st.frame < end as u32 && area.st.combat.events.is_empty() {
        assert!(area.st.combat.direct.is_empty(), "early item update at frame {}", area.st.frame);
        area.st.frame += 1;
        area.dispatch_timer_families(area.st.frame as i32, &[TimerFamily::Player]);
    }
    let combat = &area.st.combat;
    let [MissileEvent::Launch { frame, guid, owner: CASTER, missile: id, quantity: 19, aim: (110, 100) }] = combat.events.as_slice() else {
        panic!("expected one left-hand launch, got {:?}", combat.events);
    };
    assert_eq!((*frame, *id), (area.st.frame, missile));
    assert_eq!(combat.flights[guid].skill, skill::LEFT_HAND_THROW);
    let arms = &combat.arms[&CASTER];
    assert_eq!(arms.weapon.as_ref().unwrap().stat(cstat::QUANTITY), 12);
    assert_eq!(arms.other.as_ref().unwrap().stat(cstat::QUANTITY), 19);
    let items = &area.st.loot.as_mut().unwrap().inventory(0).items;
    assert_eq!((items[0].stat(cstat::QUANTITY), items[1].stat(cstat::QUANTITY)), (12, 19));
    assert_eq!(items[1].stat(cstat::DURABILITY), max);
    flush_direct(&mut area.st, &mut game);
    let quantity = update_item_stats(ids[1], true, cstat::QUANTITY, 19, 0);
    let durability = update_item_stats(ids[1], true, cstat::DURABILITY, max as u32, 0);
    assert_eq!(game.clients[0].queue.chain().concat(), [quantity, durability].concat());
    assert!(game.clients[1].queue.chain().is_empty());
}

/// A missing coordinate stops the throw before payment. The missile's distance check runs
/// after payment, so rejecting that launch still costs an axe and sends the quantity update.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn left_hand_throw_spends_after_aim_validation_before_missile_creation() {
    for (aim, remaining) in [((0, 100), 20), ((200, 100), 19)] {
        let (mut area, ids) = dual_axes(BARBARIAN, |item| {
            left_axes(item);
            item.set(cstat::DURABILITY, item.stat(cstat::MAXDURABILITY));
        });
        area.st.combat.sorc.cursor.insert(CASTER, aim);
        area.st.combat.current_skill.insert(CASTER, skill::LEFT_HAND_THROW);
        assert!(area.with_ctx(|ctx| ctx.left_hand_throw(CASTER, skill::LEFT_HAND_THROW, 1)));
        assert!(area.st.combat.events.is_empty());
        assert!(area.st.combat.flights.is_empty());
        let stack = &area.st.loot.as_mut().unwrap().inventory(0).items[1];
        assert_eq!(stack.stat(cstat::QUANTITY), remaining, "aim {aim:?}");
        if remaining == 20 {
            assert!(area.st.combat.direct.is_empty());
        } else {
            assert_eq!(area.st.combat.direct, [(0, update_item_stats(ids[1], true, cstat::QUANTITY, 19, 0))]);
        }
    }
}

fn in_belt(item: &mut Item) {
    item.mode = imode::BELT;
    item.pos = (0, 0);
}

/// Search carried items in order, excluding the cursor. Use a matching scroll or nonempty book
/// through its grid.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn scroll_and_book_skills_use_the_first_matching_item() {
    let (mut area, g) = loot_area(&[
        (b"tsc ", |i| on_cursor(None)(i)),
        (b"tbk ", |i| stored(0, 0, Some(5))(i)),
        (b"tsc ", in_belt),
        (b"isc ", |i| stored(2, 0, None)(i)),
        (b"tsc ", |i| stored(3, 0, None)(i)),
    ]);
    let (tome, belt_scroll, identify) = (g[1], g[2], g[3]);
    let mut fails = Vec::new();
    let run = |area: &mut Area, skill_id: i32| {
        area.st.combat.world_skill_uses.clear();
        let ok = area.with_ctx(|ctx| ctx.dispatch_srvdofunc(CASTER, skill_id, 1, 113));
        (ok, area.st.combat.world_skill_uses.clone())
    };
    let cases = [
        (SCROLL_OF_TOWN_PORTAL, Some(WorldSkillUse::Belt(belt_scroll))),
        (BOOK_OF_TOWN_PORTAL, Some(WorldSkillUse::Stored(tome))),
        (SCROLL_OF_IDENTIFY, Some(WorldSkillUse::Stored(identify))),
        (BOOK_OF_IDENTIFY, None),
    ];
    for (skill_id, want) in cases {
        let want_uses: Vec<_> = want.into_iter().map(|request| (0, request)).collect();
        let got = run(&mut area, skill_id);
        if got != (want.is_some(), want_uses.clone()) {
            fails.push(format!("skill {skill_id}: {got:?}, want {want_uses:?}"));
        }
    }
    let inventory = area.st.loot.as_mut().unwrap().inventory(0);
    let book = inventory.items.iter_mut().find(|i| i.guid == tome).unwrap();
    set_quantity(book, 0);
    let got = run(&mut area, BOOK_OF_TOWN_PORTAL);
    if got != (false, Vec::new()) {
        fails.push(format!("an empty tome: {got:?}"));
    }
    assert!(fails.is_empty(), "{fails:#?}");
}

/// Sliding a belt item down appends it to the carried list. The next cast therefore
/// reaches the backpack in insertion order before returning to the bottom belt slot.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn portal_scroll_selection_follows_belt_column_compaction() {
    use crate::item::generate::flag;

    let (mut area, ids) = loot_area(&[
        (b"mbl ", |i| equipped(crate::item::equip::body::BELT)(i)),
        (b"tbk ", |i| stored(0, 0, Some(1))(i)),
        (b"isc ", |i| stored(2, 0, None)(i)),
        (b"tsc ", in_belt),
        (b"tsc ", |i| { in_belt(i); i.pos.0 = 4; }),
        (b"tsc ", |i| { in_belt(i); i.pos.0 = 8; }),
        (b"tsc ", |i| stored(6, 0, None)(i)),
        (b"tsc ", |i| stored(4, 0, None)(i)),
    ]);
    assert_eq!(ids, [1, 2, 3, 4, 5, 6, 7, 8]);
    let mut game = Game { clients: vec![placed_archer()], ..Default::default() };
    let inventory = area.st.loot.as_mut().unwrap().inventory(0);
    inventory.skills.iter_mut().find(|s| s.0 == SCROLL_OF_TOWN_PORTAL).unwrap().1 = 5;
    let check = |area: &mut Area, expected: &[(u32, u8, i32)]| {
        let inventory = area.st.loot.as_mut().unwrap().inventory(0);
        let scrolls: Vec<_> = inventory.items.iter().filter(|i| i.guid >= 4)
            .map(|i| (i.guid, i.mode, i.pos.0)).collect();
        assert_eq!(scrolls, expected);
        let stock: Vec<_> = inventory.skills.iter().filter(|s| s.0 == SCROLL_OF_TOWN_PORTAL)
            .map(|s| s.1).collect();
        assert_eq!(stock, [expected.len() as i32]);
        assert_eq!(inventory.items.iter().find(|i| i.guid == 3).unwrap().flags & flag::CURSOR, 0);
    };
    let arm_identify = |area: &mut Area, game: &mut Game| {
        assert_eq!(area.use_stored_item(game, 0, 3, false, None), Some(Status::Ok));
        let inventory = area.st.loot.as_mut().unwrap().inventory(0);
        assert_ne!(inventory.items.iter().find(|i| i.guid == 3).unwrap().flags & flag::CURSOR, 0);
    };
    let cast = |area: &mut Area, game: &mut Game, expected: WorldSkillUse| {
        assert!(area.with_ctx(|ctx| ctx.dispatch_srvdofunc(CASTER, SCROLL_OF_TOWN_PORTAL, 1, 113)));
        let uses = std::mem::take(&mut area.st.combat.world_skill_uses);
        assert_eq!(uses, [(0, expected)]);
        let status = match uses[0].1 {
            WorldSkillUse::Belt(id) => area.use_belt_at(game, 0, id, false, false, Some(&mut |_| true)),
            WorldSkillUse::Stored(id) => area.use_stored_item(game, 0, id, false, Some(&mut |_| true)),
            _ => unreachable!(),
        };
        assert_eq!(status, Some(Status::Ok));
    };

    let first = (7, imode::CONTAINER, 6);
    let second = (8, imode::CONTAINER, 4);
    check(&mut area, &[(4, imode::BELT, 0), (5, imode::BELT, 4), (6, imode::BELT, 8), first, second]);
    arm_identify(&mut area, &mut game);
    cast(&mut area, &mut game, WorldSkillUse::Belt(4));
    check(&mut area, &[first, second, (5, imode::BELT, 0), (6, imode::BELT, 4)]);

    arm_identify(&mut area, &mut game);
    assert_eq!(area.use_belt_at(&mut game, 0, 5, false, false, Some(&mut |_| true)), Some(Status::Ok));
    check(&mut area, &[first, second, (6, imode::BELT, 0)]);

    cast(&mut area, &mut game, WorldSkillUse::Stored(7));
    check(&mut area, &[second, (6, imode::BELT, 0)]);
}

/// Stack removal rejects invalid lengths and unowned items. Even an owned item returns a
/// parameter error and remains unchanged.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn remove_stack_item_answers_like_the_handler() {
    let (area, g) = loot_area(&[(b"tsc ", |i| stored(0, 0, None)(i)), (b"jav ", |i| on_cursor(Some(5))(i))]);
    let packet = |guid: u32| [[0x22].as_slice(), &guid.to_le_bytes()].concat();
    let before = area.st.loot.as_ref().unwrap().inventories.iter().find(|i| i.client == 0).unwrap().items.len();
    let answers = [
        area.remove_stack_item(0, &[0x22, 1, 2, 3]),
        area.remove_stack_item(0, &packet(0x7777)),
        area.remove_stack_item(0, &packet(g[0])),
        area.remove_stack_item(0, &packet(g[1])),
    ];
    assert_eq!(answers, [Some(Status::BadParams), Some(Status::BadTarget), Some(Status::BadParams), Some(Status::BadParams)]);
    let after = area.st.loot.as_ref().unwrap().inventories.iter().find(|i| i.client == 0).unwrap().items.len();
    assert_eq!(after, before);
}

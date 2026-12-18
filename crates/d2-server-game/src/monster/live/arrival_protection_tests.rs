use super::*;
use crate::egress::frame::relation;
use crate::monster::ai::AiHost;
use crate::monster::ai_scan::can_target_unit;
use crate::monster::live::ai_view::{AiView, ai_id, can_be_attacked, set_unit_flag};
use crate::monster::live_tests::kill_award_area;

const PLAYER: UnitId = 0;
const OTHER_PLAYER: UnitId = 1;
const MONSTER: UnitId = 2;
const PET: UnitId = 3;

const UNITFLAG_TARGETABLE: u32 = 2;
const UNITFLAG_CANBEATTACKED: u32 = 4;
const UNITFLAG_ISVALIDTARGET: u32 = 8;
const UNITFLAG_NOXP: u32 = 0x0001_0000;
const UNITFLAG_NOTC: u32 = 0x0002_0000;

fn game_for_area(area: &Area) -> Game {
    let mut game = Game::default();
    for unit in area.st.units.iter().filter(|u| u.kind == UNIT_PLAYER) {
        let mut vitals = crate::egress::vitals::PlayerVitals::default();
        vitals.position = (unit.pos.0 as u32, unit.pos.1 as u32);
        vitals.hitpoints = unit.stat(stat::HITPOINTS);
        vitals.max_life = unit.stat(stat::MAXHP);
        let client = crate::egress::frame::Client {
            guid: unit.guid,
            room: unit.room,
            unit: Some(vitals),
            ..crate::egress::frame::Client::default()
        };
        game.clients.push(client);
    }
    game
}

fn bare_arms() -> combat::Arms {
    let record = AnimRecord::default_record();
    combat::Arms {
        weapon: None,
        other: None,
        attack: record.clone(),
        throw: record.clone(),
        cast: record.clone(),
        sequence: record.clone(),
        skill1: record.clone(),
        kick: record.clone(),
        skill2: record,
        boots: None,
        weapon_anim_class: 0,
        reserve: Vec::new(),
        reequip_weapon: None,
    }
}

fn field_area_with_pet() -> Area {
    let mut area = kill_award_area();
    area.st.map.rooms[0].town = false;
    area.st.map.add_room(RoomGrid::new(90, 90, 24, 24, false));
    area.st.map.room_acts = vec![0, 0];
    area.st.map_rooms = true;
    area.st.rules.class.flags2 |= 1 << (flag::IS_ATT & 31);
    let pet = SpawnSpec { guid: 100, x: 103, y: 100, seed: (3, 4), room: 1, class: None, creation_level: None };
    area.add_spawns(&Game::default(), &[pet], 1);
    area.with_ctx(|ctx| {
        let p0_guid = ctx.u(PLAYER).guid;
        let p1_guid = ctx.u(OTHER_PLAYER).guid;
        let pet_ai = ctx.um(PET).ai.as_mut().expect("pet AI");
        pet_ai.ai.owner_ex_type = UNIT_PLAYER;
        pet_ai.ai.owner_ex_guid = p0_guid;
        ctx.um(PLAYER).set(stat::HITPOINTS, 200 << 8);
        ctx.um(PLAYER).set(stat::MAXHP, 200 << 8);
        ctx.um(MONSTER).set(stat::HITPOINTS, 200 << 8);
        ctx.um(MONSTER).set(stat::MAXHP, 200 << 8);
        ctx.um(PET).set(stat::HITPOINTS, 200 << 8);
        ctx.um(PET).set(stat::MAXHP, 200 << 8);
        ctx.st.combat.player_lists.insert(
            OTHER_PLAYER,
            vec![combat::ListEntry { guid: p0_guid, relationship_flags: relation::HOSTILE, ..Default::default() }],
        );
        ctx.st.combat.player_lists.insert(
            PLAYER,
            vec![combat::ListEntry { guid: p1_guid, relationship_flags: relation::HOSTILE, ..Default::default() }],
        );
    });
    area
}

fn monster_can_target(ctx: &mut Ctx<'_>, target: UnitId) -> bool {
    let mut m = ctx.u(MONSTER).ai.clone().expect("monster AI");
    m.id = ai_id(MONSTER);
    let mut view = AiView { ctx, unit: MONSTER };
    can_target_unit(&mut view, &mut m, ai_id(target))
}

#[test]
fn arrival_protection_blocks_targeting_flags_and_damage_including_pets() {
    let mut area = field_area_with_pet();
    area.st.frame = 50;
    area.arm_arrival_protection(0);

    assert!(area.st.is_arrival_protected(PLAYER));
    assert!(!area.st.is_arrival_protected(OTHER_PLAYER));
    assert!(!can_be_attacked(&area.st, PLAYER));
    assert!(!can_be_attacked(&area.st, PET));
    assert!(can_be_attacked(&area.st, OTHER_PLAYER));

    area.with_ctx(|ctx| {
        assert!(!ctx.check_if_can_attack(MONSTER, PLAYER));
        assert!(!ctx.check_if_can_attack(PLAYER, MONSTER));
        assert!(!ctx.check_if_can_attack(MONSTER, PET));
        assert!(!ctx.check_if_can_attack(PET, MONSTER));
        assert!(!ctx.check_if_can_attack(OTHER_PLAYER, PLAYER));
        assert!(!ctx.check_if_can_attack(PLAYER, OTHER_PLAYER));
        assert!(ctx.check_if_can_attack(MONSTER, OTHER_PLAYER));

        let view = AiView { ctx, unit: MONSTER };
        let p_flags = view.unit_flags(ai_id(PLAYER));
        assert_eq!(p_flags & UNITFLAG_CANBEATTACKED, 0);
        assert_ne!(p_flags & UNITFLAG_TARGETABLE, 0);
        assert_ne!(p_flags & UNITFLAG_ISVALIDTARGET, 0);

        let pet_flags = view.unit_flags(ai_id(PET));
        assert_eq!(pet_flags & UNITFLAG_CANBEATTACKED, 0);
        assert_ne!(pet_flags & UNITFLAG_TARGETABLE, 0);
        assert_ne!(pet_flags & UNITFLAG_ISVALIDTARGET, 0);

        // Mutating an unrelated flag while protected must not bake !UNITFLAG_CANBEATTACKED into flag_delta.
        set_unit_flag(ctx, PET, UNITFLAG_NOTC, true);

        assert!(!monster_can_target(ctx, PLAYER));
        assert!(!monster_can_target(ctx, PET));
        assert!(monster_can_target(ctx, OTHER_PLAYER));

        for (attacker, victim, hit_flags) in [
            (MONSTER, PLAYER, 0),
            (MONSTER, PLAYER, 0x1000),
            (PLAYER, MONSTER, 0x1000),
            (MONSTER, PET, 0x1000),
            (PET, MONSTER, 0x1000),
        ] {
            let hp_before = ctx.u(victim).stat(stat::HITPOINTS);
            let mut damage = Damage { result_flags: 3, hit_flags, dmg_total: 256, ..Default::default() };
            ctx.apply_damage_to_unit(attacker, victim, &mut damage, false);
            assert_eq!(damage.result_flags, 0);
            assert_eq!(ctx.u(victim).stat(stat::HITPOINTS), hp_before);
        }
    });

    area.clear_arrival_protection(0);
    assert!(!area.st.is_arrival_protected(PLAYER));
    assert!(can_be_attacked(&area.st, PLAYER));
    assert!(can_be_attacked(&area.st, PET));
}

#[test]
fn arrival_protection_expires_automatically_and_clears_immediately() {
    let mut area = field_area_with_pet();
    area.st.frame = 100;
    area.arm_arrival_protection(0);
    let until = area.st.units[PLAYER as usize].arrival_protect_until.expect("protection armed");
    assert_eq!(until, 100 + ARRIVAL_GRACE_FRAMES);

    area.st.frame = until - 1;
    assert!(area.st.is_arrival_protected(PLAYER));
    assert!(!can_be_attacked(&area.st, PLAYER));

    area.st.frame = until;
    assert!(!area.st.is_arrival_protected(PLAYER));
    assert!(can_be_attacked(&area.st, PLAYER));
    assert!(can_be_attacked(&area.st, PET));

    area.with_ctx(|ctx| {
        assert!(ctx.check_if_can_attack(MONSTER, PLAYER));
        assert!(ctx.check_if_can_attack(PLAYER, MONSTER));
        assert!(ctx.check_if_can_attack(MONSTER, PET));
        assert!(ctx.check_if_can_attack(PET, MONSTER));
        assert!(monster_can_target(ctx, PLAYER));
        assert!(monster_can_target(ctx, PET));

        let hp_before = ctx.u(PLAYER).stat(stat::HITPOINTS);
        let mut damage = Damage { result_flags: 3, dmg_total: 256, ..Default::default() };
        ctx.apply_damage_to_unit(MONSTER, PLAYER, &mut damage, false);
        assert_eq!(ctx.u(PLAYER).stat(stat::HITPOINTS), hp_before - 256);
    });

    area.arm_arrival_protection(0);
    assert!(area.st.is_arrival_protected(PLAYER));
    area.clear_arrival_protection(0);
    assert!(!area.st.is_arrival_protected(PLAYER));
    area.with_ctx(|ctx| {
        assert!(ctx.check_if_can_attack(MONSTER, PLAYER));
        assert!(monster_can_target(ctx, PLAYER));
        let hp_before = ctx.u(PLAYER).stat(stat::HITPOINTS);
        let mut damage = Damage { result_flags: 3, hit_flags: 0x1000, dmg_total: 256, ..Default::default() };
        ctx.apply_damage_to_unit(MONSTER, PLAYER, &mut damage, false);
        assert_eq!(ctx.u(PLAYER).stat(stat::HITPOINTS), hp_before - 256);
    });
}

#[test]
fn ai_view_rmw_set_unit_flags_while_protected_preserves_can_be_attacked() {
    let mut area = field_area_with_pet();
    area.st.frame = 50;
    area.arm_arrival_protection(0);
    let until = area.st.units[PLAYER as usize].arrival_protect_until.expect("protection armed");

    area.with_ctx(|ctx| {
        let mut view = AiView { ctx, unit: MONSTER };
        let flags = view.unit_flags(ai_id(PET));
        assert_eq!(flags & UNITFLAG_CANBEATTACKED, 0);
        view.set_unit_flags(ai_id(PET), flags | UNITFLAG_NOTC);
        let after = view.unit_flags(ai_id(PET));
        assert_ne!(after & UNITFLAG_NOTC, 0);
        assert_eq!(after & UNITFLAG_CANBEATTACKED, 0);
    });

    area.st.frame = until;
    assert!(!area.st.is_arrival_protected(PLAYER));
    assert!(can_be_attacked(&area.st, PET));
    area.with_ctx(|ctx| {
        let view = AiView { ctx, unit: MONSTER };
        let flags = view.unit_flags(ai_id(PET));
        assert_ne!(flags & UNITFLAG_CANBEATTACKED, 0);
        assert_ne!(flags & UNITFLAG_NOTC, 0);
    });

    area.arm_arrival_protection(0);
    area.with_ctx(|ctx| {
        let mut view = AiView { ctx, unit: MONSTER };
        let flags = view.unit_flags(ai_id(PET));
        assert_eq!(flags & UNITFLAG_CANBEATTACKED, 0);
        view.set_unit_flags(ai_id(PET), flags | UNITFLAG_NOXP);
    });
    area.clear_arrival_protection(0);
    assert!(can_be_attacked(&area.st, PET));
    area.with_ctx(|ctx| {
        let view = AiView { ctx, unit: MONSTER };
        let flags = view.unit_flags(ai_id(PET));
        assert_ne!(flags & UNITFLAG_CANBEATTACKED, 0);
        assert_ne!(flags & UNITFLAG_NOXP, 0);
    });
}

#[test]
fn rejected_attack_and_skill_keep_arrival_protection_while_accepted_action_clears_it() {
    let mut area = field_area_with_pet();
    let game = game_for_area(&area);
    let monster_guid = area.st.units[MONSTER as usize].guid;
    area.st.frame = 50;
    area.arm_arrival_protection(0);

    // Invalid target GUID and out-of-range or rejected point skills must not strip arrival protection.
    assert!(area.player_attack_hand(&game, 0, 0x07, UNIT_MONSTER, 0xDEAD_BEEF).is_none());
    assert!(area.st.is_arrival_protected(PLAYER));

    area.player_skill_at_hand(&game, 0, true, 1000, 1000);
    assert!(area.st.is_arrival_protected(PLAYER));

    area.player_skill_at_hand(&game, 0, false, 100, 100);
    assert!(area.st.is_arrival_protected(PLAYER));

    // No combat rules installed yet, so point Attack is rejected inside player_skill_at_hand.
    area.player_skill_at_hand(&game, 0, true, 101, 100);
    assert!(area.st.is_arrival_protected(PLAYER));

    // Accepted shift-attack clears arrival protection immediately.
    assert!(area.player_attack_hand(&game, 0, 0x07, UNIT_MONSTER, monster_guid).is_none());
    assert!(!area.st.is_arrival_protected(PLAYER));

    // Accepted approach attack clears arrival protection and returns a WalkRequest.
    area.st.units[PLAYER as usize].mode = PLAYER_NEUTRAL;
    area.arm_arrival_protection(0);
    assert!(area.player_attack_hand(&game, 0, 0x06, UNIT_MONSTER, monster_guid).is_some());
    assert!(!area.st.is_arrival_protected(PLAYER));

    // Rejected usability check (not enough mana) must keep arrival protection armed.
    area.st.units[PLAYER as usize].mode = PLAYER_NEUTRAL;
    let mut attack_row = combat::SkillRow::default();
    attack_row.flags = 0x400;
    let mut spell_row = combat::SkillRow::default();
    spell_row.flags = 0x400;
    spell_row.mana = 50;
    let mut rules = combat::CombatRules::default();
    rules.skills = std::sync::Arc::new(vec![attack_row, spell_row]);
    area.st.combat.rules = Some(rules);
    area.st.combat.arms.insert(PLAYER, bare_arms());
    area.st.combat.skill_levels.entry(PLAYER).or_default().insert(1, 1);
    area.st.combat.right_skill.insert(PLAYER, 1);
    area.arm_arrival_protection(0);
    area.player_skill_at_hand(&game, 0, false, 101, 100);
    assert!(area.st.is_arrival_protected(PLAYER));

    // Accepted point skill clears arrival protection once usability and state checks pass.
    area.player_skill_at_hand(&game, 0, true, 101, 100);
    assert!(!area.st.is_arrival_protected(PLAYER));
}

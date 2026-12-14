use super::*;
use crate::monster::ai::UNIT_PLAYER;
use crate::monster::ai_pet::pet_priority;
use crate::monster::hit::stat::ITEM_TOHIT_PERCENT;
use crate::monster::live::combat::{self, Arms, Equipped, MissileEvent, WeaponProfile, cstat, layer, summon::PetList};

#[test]
fn extended_flags_share_the_pending_monster_warp() {
    let (_, mut area) = mode_observers();
    let pet = ai_id(2);
    with_view(&mut area, 2, |v| {
        let flags = v.unit_flags(pet);
        for id in [0, ai_id(0), ai_id(3), OBJECT_BASE] {
            v.set_unit_flags_ex(id, 0x1_0000);
            assert_eq!(v.unit_flags_ex(id), 0);
        }
        assert!(v.ctx.st.teleported.is_empty());
        v.set_unit_flags_ex(pet, 0x1_0001);
        assert!(v.ctx.st.teleported.contains(&2));
        assert_eq!(v.unit_flags_ex(pet) & 0x1_0000, 0x1_0000);
        v.set_unit_flags_ex(pet, 1);
        assert!(v.ctx.st.teleported.is_empty());
        assert_eq!(v.unit_flags_ex(pet) & 0x1_0000, 0);
        assert_eq!(v.unit_flags(pet), flags);
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn distant_skeleton_relocation_warps_once_per_recipient_only_on_success() {
    use d2_gs::d2gs_messages::{ServerMessage, s2c};

    let data = installed();
    let players = [(83, 83), (95, 100)];
    let game = Game { clients: vec![client(0, players[0]), client(1, players[1])], ..Game::default() };
    for blocked in [true, false] {
        let mut area = data.area(Fixture::new(EXPANSION, &[(363, (126, 126))], &players));
        area.st.init_mark = area.st.units.len();
        area.clear_update_data();
        let ai = &mut monster_ai(&mut area, 2).ai;
        ai.owner_ex_type = UNIT_PLAYER;
        ai.owner_ex_guid = game.clients[0].guid;
        if blocked {
            area.st.map.rooms[0].cells.fill(1);
        }
        think(&mut area, 2);
        assert_eq!(thinks(&area, 2), ["ThinkNecroPet"]);
        assert_eq!(calls_of(&area, B::SpawnFindRandomPositionForMonster), [vec![ROOM as i32, 0, 363, 0]]);
        let flags = with_view(&mut area, 2, |v| v.unit_flags_ex(ai_id(2)));
        if blocked {
            assert!(calls_of(&area, B::ROOMLinkUnitToUpdateList).is_empty());
            assert_eq!(flags, 0);
            assert!(!area.monster_linked(2));
            continue;
        }
        assert_eq!(calls_of(&area, B::ROOMLinkUnitToUpdateList), [vec![ai_id(2) as i32]]);
        assert_eq!(flags, 0x1_0000);
        assert!(area.monster_linked(2));
        assert!(!area.st.units[2].do_update, "relinking an idle pet must not request a mode update");
        let (x, y) = area.st.units[2].pos;
        let warp = ServerMessage::Reassign(s2c::Reassign {
            unit_type: 1,
            unit_id: area.st.units[2].guid,
            x: x as u16,
            y: y as u16,
            reassign: 1,
        });
        for recipient in 0..2 {
            let packets = area.monster_update(&game, recipient, 2, Some(recipient as UnitId));
            assert_eq!(ServerMessage::decode(&packets[0]).unwrap(), warp);
            assert!(!packets[1..].iter().any(|p| matches!(ServerMessage::decode(p), Ok(ServerMessage::Reassign(_)))));
        }
    }
}

#[test]
fn follow_radius_counts_roster_entries_across_pet_types() {
    let game = Game { clients: vec![client(0, (100, 100))], ..Game::default() };
    let spawn = SpawnSpec { guid: 32, x: 100, y: 110, seed: (1, 666), room: ROOM, class: None, creation_level: None };
    let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &[player_spec(0)], &[spawn]);
    let mut rules = combat::CombatRules::default();
    rules.summon.pet_types.resize(8, Default::default());
    area.st.combat.rules = Some(rules);
    area.st.ai.append_player_position(0, (104, 100));
    let mut pet = monster_ai(&mut area, 1).clone();
    pet.id = ai_id(1);
    with_view(&mut area, 1, |v| {
        let owner = ai_id(0);
        assert_eq!(v.call(B::PetsGetTotalPetCount, &[owner as i32]), 0);
        let mut lists = vec![PetList::default(); 8];
        lists[3] = PetList { max: 10, pets: vec![32, 33, 34] };
        lists[7] = PetList { max: 1, pets: vec![35] };
        v.ctx.st.combat.summon.pets.insert(0, lists);
        assert_eq!(v.pets(owner), [pet.id]);
        assert_eq!(v.call(B::PetsGetTotalPetCount, &[owner as i32]), 4);
        // Distance eight equals the enlarged radius. Removing one entry drops the radius to seven.
        assert_eq!(pet_priority(v, &mut pet, None, owner, false, true, 6), 0);
        assert_eq!(v.ctx.u(1).mode, mode::NEUTRAL);
        v.ctx.st.combat.summon.pets.get_mut(&0).unwrap()[7].pets.clear();
        assert_eq!(v.call(B::PetsGetTotalPetCount, &[owner as i32]), 3);
        assert_eq!(pet_priority(v, &mut pet, None, owner, false, true, 6), 1);
        assert_eq!(v.ctx.u(1).mode, mode::WALK);
        assert_eq!(v.ctx.u(1).path.dynamic.as_ref().unwrap().saved_target, [104, 100]);
    });
}

fn blade_area(data: &Installed) -> Area {
    let mut area = data.area(Fixture::new(EXPANSION, &[(413, (104, 100))], &[(100, 100)]));
    let rules = combat::tests::installed_combat_rules();
    let row = &rules.skills[257];
    assert_eq!((row.srvdofunc, row.summon, row.sumskill[0], row.srvmissile[1]), (44, 413, 257, 392));
    assert_eq!((rules.missiles[392].srv_do_func, rules.missiles[392].srv_hit_func), (20, 37));
    area.st.combat.rules = Some(rules);
    combat::mon_skill::init_spawned_skills(&mut area.st);
    let guid = area.st.units[0].guid;
    let blade = monster_ai(&mut area, 1);
    assert_eq!((blade.stats.ai, blade.stats.skills[0], blade.ai.arg0), (102, 257, -1));
    blade.ai.owner_ex_type = UNIT_PLAYER;
    blade.ai.owner_ex_guid = guid;
    area.st.frame = 10;
    area.st.units[0].set(stat::TOHIT, 15);
    area.st.units[0].set(ITEM_TOHIT_PERCENT, 12);
    area.st.units[1].set(stat::TOHIT, 7);
    area.st.units[1].set(ITEM_TOHIT_PERCENT, 3);
    area
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn blade_launches_once_then_inherits_owner_rating_and_weapon_mastery() {
    let data = installed();
    for armed in [false, true] {
        let mut area = blade_area(&data);
        if armed {
            let profile = WeaponProfile { types: vec![67, 45], ..Default::default() };
            let weapon = Equipped { guid: 77, profile, ..Default::default() };
            area.st.combat.arms.insert(0, Arms { weapon: Some(weapon), ..Default::default() });
            area.st.units[0].set(layer(67, cstat::ITEM_BONUS), 23);
            area.st.units[0].set(layer(45, cstat::ITEM_BONUS), 9);
            area.st.units[0].set(layer(66, cstat::ITEM_BONUS), 88);
            area.st.units[0].set(layer(67, cstat::ITEM_BONUS + 1), 51);
        }
        think(&mut area, 1);
        assert_eq!(thinks(&area, 1), ["ThinkBladeCreeper"]);
        assert_eq!(monster_ai(&mut area, 1).ai.arg2, 1);
        area.st.frame += 3;
        think(&mut area, 1);
        assert_eq!(calls_of(&area, B::SkillsCreateMissileAtTarget), [vec![1, 257, 1, 392, 104, 100]]);
        assert!(matches!(area.st.combat.events.as_slice(), [
            MissileEvent::Launch { owner: 0, guid: 1, missile: 392, aim: (104, 100), .. }
        ]));
        // Missile GUID 1 also names the player in the AI view.
        assert_eq!(area.st.combat.flights[&1].owner, 1);
        assert!(!area.st.combat.summon.stored_owner.contains_key(&0));
        assert_eq!(calls_of(&area, B::SkillsGetItemBonusDamage), if armed { vec![vec![1, 77, 0, 0]] } else { vec![] });
        // The player contributes 15 base + 5 * (20 dexterity - 7) + 20 class factor.
        assert_eq!(area.st.units[1].stats[&stat::TOHIT], 107);
        assert_eq!(area.st.units[1].stats[&ITEM_TOHIT_PERCENT], if armed { 38 } else { 15 });
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn failed_blade_launch_consumes_attempt_without_transferring_stats() {
    let mut area = blade_area(&installed());
    area.st.units[0].pos = (205, 100);
    think(&mut area, 1);
    assert_eq!(monster_ai(&mut area, 1).ai.arg2, 1);
    area.st.units[0].pos = (100, 100);
    area.st.frame += 3;
    think(&mut area, 1);
    assert_eq!(calls_of(&area, B::SkillsCreateMissileAtTarget).len(), 1);
    assert!(area.st.combat.flights.is_empty());
    assert!(calls_of(&area, B::GetAttackRate).is_empty());
    assert!(calls_of(&area, B::PlayerGetActiveWeaponForSkill).is_empty());
    assert_eq!(area.st.units[1].stats[&stat::TOHIT], 7);
    assert_eq!(area.st.units[1].stats[&ITEM_TOHIT_PERCENT], 3);
}

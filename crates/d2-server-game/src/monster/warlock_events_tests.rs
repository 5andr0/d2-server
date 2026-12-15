use super::*;
use crate::egress::frame::{Client, STATE_JOINING};
use crate::monster::live_tests::kill_award_area;

const ACTIVE: [u32; 2] = [STATE_IN_GAME; 2];

fn fixture() -> (Area, Game) {
    let mut area = kill_award_area();
    area.st.rules.native_d2r = true;
    let mut game = Game::default();
    for (index, player) in area.st.units[..2].iter_mut().enumerate() {
        let class = if index == 0 { 7 } else { 4 };
        player.class_id = i32::from(class);
        game.clients.push(Client {
            guid: player.guid, class, connection_state: STATE_IN_GAME, unit: Some(Default::default()),
            room: Some(index as u32 + 1), ..Default::default()
        });
    }
    (area, game)
}

fn events(client: &mut Client) -> Vec<NativeEvent> {
    let bytes = std::mem::take(&mut client.queue).chain().concat();
    let mut input = bytes.as_slice();
    let mut out = Vec::new();
    while !input.is_empty() {
        let size = d2_gs::d2r::frame_len(input).unwrap().unwrap();
        out.push(NativeEvent::decode(&input[..size]).unwrap());
        input = &input[size..];
    }
    out
}

fn list_pet(area: &mut Area, slot: UnitId, class: i32, skill: i32, rank: i32) -> WarlockMinion {
    let mut pet = area.st.units[2].clone();
    pet.id = slot;
    pet.guid = 100 + slot;
    pet.class_id = class;
    pet.mode = mode::NEUTRAL;
    pet.set(stat::HITPOINTS, 256);
    let guid = pet.guid;
    area.st.units.push(pet);
    let lists = area.st.combat.summon.pets.entry(0).or_default();
    lists.push(summon::PetList { max: 1, pets: vec![guid] });
    area.with_ctx(|ctx| ctx.register_warlock_minion(slot, skill, rank));
    WarlockMinion { unit_id: guid, class_id: class as u16, skill_id: skill as u16, skill_level: rank as u8, bound: skill == 382 }
}

#[test]
fn roster_replaces_all_minions_and_clears_after_death_and_unlisting() {
    let (mut area, mut game) = fixture();
    let owner_id = game.clients[0].guid;
    let state = |minions| NativeEvent::WarlockState(WarlockState { owner_id, minions });
    let mut check = |area: &mut Area, expected: &[NativeEvent]| {
        area.sync_warlock_states(&mut game, &ACTIVE).unwrap();
        for client in &mut game.clients {
            assert_eq!(events(client), expected);
        }
    };
    check(&mut area, &[state(vec![])]);
    let goat = list_pet(&mut area, 3, 742, 373, 9);
    let bound = list_pet(&mut area, 4, 5, 382, 12);
    list_pet(&mut area, 5, 271, 75, 4);
    check(&mut area, &[state(vec![goat, bound.clone()])]);
    area.st.combat.set_player_skill(0, 373, 15);
    check(&mut area, &[]);
    area.st.units[3].mode = mode::DEATH;
    check(&mut area, &[state(vec![bound])]);
    area.st.combat.summon.pets.remove(&0);
    check(&mut area, &[state(vec![])]);
    check(&mut area, &[]);
}

#[test]
fn join_act_resync_and_departure_only_replace_rosters() {
    let (mut area, mut game) = fixture();
    let owner_id = game.clients[0].guid;
    let bound = list_pet(&mut area, 3, 34, 382, 6);
    let state = NativeEvent::WarlockState(WarlockState { owner_id, minions: vec![bound] });
    game.clients[0].connection_state = STATE_JOINING;
    area.sync_warlock_states(&mut game, &[STATE_JOINING, STATE_IN_GAME]).unwrap();
    assert!(events(&mut game.clients[1]).is_empty());
    game.clients[0].connection_state = STATE_IN_GAME;
    game.clients[1].connection_state = STATE_JOINING;
    area.sync_warlock_states(&mut game, &[STATE_JOINING; 2]).unwrap();
    assert_eq!(events(&mut game.clients[0]), [state.clone()]);
    area.with_ctx(|ctx| ctx.warlock_success(0, 382, Some(2)));
    flush_direct(&mut area.st, &mut game);
    assert_eq!(events(&mut game.clients[0]).len(), 1);
    assert!(events(&mut game.clients[1]).is_empty());
    game.clients[1].connection_state = STATE_IN_GAME;
    for previous in [STATE_JOINING, STATE_CHANGING_ACT] {
        flush_direct(&mut area.st, &mut game);
        area.sync_warlock_states(&mut game, &[STATE_IN_GAME, previous]).unwrap();
        assert!(events(&mut game.clients[0]).is_empty());
        assert_eq!(events(&mut game.clients[1]), [state.clone()]);
    }
    area.clear_warlock_owner(&mut game, 0);
    assert_eq!(events(&mut game.clients[1]), [NativeEvent::WarlockState(WarlockState { owner_id, minions: vec![] })]);
}

#[test]
fn successes_share_serial_and_use_original_target_even_after_free() {
    let (mut area, mut game) = fixture();
    let first = game.clients[0].guid;
    let second = game.clients[1].guid;
    let target = area.st.units[2].guid;
    let success = |owner_id, skill_id, serial, target_id| NativeEvent::WarlockSkillSuccess { owner_id, skill_id, serial, target_id };
    area.with_ctx(|ctx| {
        ctx.warlock_success(0, 375, None);
        ctx.free_unit(2);
        ctx.warlock_success(0, 379, Some(2));
    });
    flush_direct(&mut area.st, &mut game);
    assert_eq!(events(&mut game.clients[0]), [success(first, 379, 1, target)]);
    assert!(events(&mut game.clients[1]).is_empty());
    game.clients[1].adjacent_rooms.push(1);
    area.with_ctx(|ctx| {
        ctx.warlock_success(0, 380, Some(2));
        ctx.warlock_success(0, 381, None);
        ctx.warlock_success(1, 382, Some(2));
    });
    flush_direct(&mut area.st, &mut game);
    let expected = [
        success(first, 380, 2, target),
        success(first, 381, 3, u32::MAX),
        success(second, 382, 4, target),
    ];
    for client in &mut game.clients {
        assert_eq!(events(client), expected);
    }
}

#[test]
fn classic_emits_neither_rosters_nor_successes() {
    let (mut area, mut game) = fixture();
    area.st.rules.native_d2r = false;
    list_pet(&mut area, 3, 744, 377, 1);
    area.with_ctx(|ctx| ctx.warlock_success(0, 379, Some(2)));
    flush_direct(&mut area.st, &mut game);
    area.sync_warlock_states(&mut game, &[STATE_JOINING; 2]).unwrap();
    area.clear_warlock_owner(&mut game, 0);
    assert!(game.clients.iter_mut().all(|client| events(client).is_empty()));
}

#[test]
fn oversized_rank_cannot_publish_a_truncated_roster() {
    let (mut area, mut game) = fixture();
    list_pet(&mut area, 3, 743, 376, 256);
    assert!(area.sync_warlock_states(&mut game, &ACTIVE).is_err());
    assert!(game.clients.iter_mut().all(|client| events(client).is_empty()));
}

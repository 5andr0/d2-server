//! Equipment state changes on admission, live item moves and act travel.

use super::inventory_moves::{carry, equipped, loot_area, loot_data, move_packet, run};
use super::{ARCHER_GUID, Area, archer_client, stat};
use crate::egress::frame::Game;
use crate::item::{affix::ModList, drop::quality, equip::Wearer, generate::flag, pickup::Status, stats, tables::i16_at};
use crate::monster::states::{ITEMSTATCOST_MEMBER, STATES_MEMBER, StatList, StateRules, delta_packets, send_width};
use d2_gs::unit_states::{StateMessage, decode_state_message};

const STATE: u32 = 98;
const GENERIC: u32 = 175;
const MONSTER: u32 = 176;

fn installed_states() -> StateRules {
    let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let mut read = |member: &str| archives.read(member).unwrap().unwrap().bytes;
    StateRules::parse(&read(STATES_MEMBER), &read(ITEMSTATCOST_MEMBER)).unwrap()
}

fn equipped_set(class: i32, set: i16, slots: &[u8]) -> Area {
    let (mut area, _) = loot_area(&[]);
    let data = loot_data();
    area.st.rules.states = installed_states();
    let player = &mut area.st.units[0];
    player.class_id = class;
    player.set(stat::LEVEL, 99);
    player.set(stat::STRENGTH, 250);
    player.set(stat::DEXTERITY, 250);
    player.states.clear_changes();
    let loot = area.st.loot.as_mut().unwrap();
    let pieces = data.tables.sets.iter().enumerate().filter(|(_, row)| i16_at(&row.row, 0x2C) == set);
    for ((index, row), &slot) in pieces.zip(slots) {
        carry(loot, &row.code.to_le_bytes(), |item| {
            equipped(slot)(item);
            item.quality = quality::SET;
            item.file_index = index as i32;
            item.flags |= flag::IDENTIFIED;
        });
    }
    // Admission prepares inventory bonuses for skill selection before the area gets a unit.
    let inv = loot.inventory(0);
    let wearer = Wearer { class_id: class, level: 99, strength: 250, dexterity: 250, weapon_req_percent: 0, expansion: true };
    inv.item_stats = stats::player_item_stats(&data.tables, &inv.items, inv.primary_weapon, &wearer);
    area
}

fn on(state: u32) -> StateMessage {
    StateMessage::On { unit_type: 0, unit_id: ARCHER_GUID, state: state as u8 }
}

fn off(state: u32) -> StateMessage {
    StateMessage::Off { unit_type: 0, unit_id: ARCHER_GUID, state: state as u8 }
}

fn deltas(area: &Area) -> Vec<StateMessage> {
    let player = &area.st.units[0];
    let rules = &area.st.rules.states;
    delta_packets(0, player.guid, &player.states, rules)
        .iter()
        .map(|packet| decode_state_message(packet, |s| send_width(rules, s)).unwrap().0)
        .collect()
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn trang_oul_disguise_stays_off_after_act_travel_until_reequipped() {
    let mut area = equipped_set(2, 21, &[1, 3, 5, 10, 8]);
    let inv = area.st.loot.as_mut().unwrap().inventory(0);
    let helm = inv.items[0].guid;
    assert_eq!(inv.item_stats[&((STATE << 16) | MONSTER)], 1);
    stats::sync_player(&mut area.st, 0, 0);
    assert!(area.st.units[0].state(MONSTER));
    assert_eq!(deltas(&area), [on(MONSTER)]);
    area.st.units[0].states.clear_changes();

    // The full set also grants level 3 Fire Mastery. Complete the first
    // passive refresh before separating travel from subsequent rebuilds.
    let mut client = archer_client(0xFFFF, 0).client;
    client.class = 2;
    client.level = 99;
    let mut game = Game { clients: vec![client], ..Default::default() };
    area.sync_players_in(&game);
    assert!(matches!(
        deltas(&area).as_slice(),
        [StateMessage::Set { unit_type: 0, unit_id: ARCHER_GUID, state: 71, stats }]
            if stats.iter().any(|entry| entry.stat == 329 && entry.value == 44)
    ));
    area.st.units[0].states.clear_changes();

    area.warp_player_to_act(0, 95, 100, 1);
    game.clients[0].room = Some(1);
    game.clients[0].unit.as_mut().unwrap().position = (95, 100);
    assert_eq!(deltas(&area), [off(MONSTER)]);
    area.st.units[0].states.clear_changes();
    area.sync_players_in(&game);
    area.sync_players_in(&game);
    assert_eq!(area.st.units[0].stat((MONSTER << 16) | STATE), 1);
    assert!(!area.st.units[0].state(MONSTER));
    assert!(deltas(&area).is_empty());

    assert_eq!(run(&mut area, vec![0x1C, 1, 0]), Status::Ok);
    assert_eq!(area.st.units[0].stat((MONSTER << 16) | STATE), 0);
    assert_eq!(run(&mut area, move_packet(0x1A, &[helm, 1])), Status::Ok);
    assert!(area.st.units[0].state(MONSTER));
    assert_eq!(run(&mut area, vec![0x1C, 1, 0]), Status::Ok);
    assert!(!area.st.units[0].state(MONSTER));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn tal_rasha_generic_state_survives_act_travel_and_ends_on_break() {
    let mut area = equipped_set(1, 19, &[8, 2, 4, 3, 1]);
    let helm = area.st.loot.as_mut().unwrap().inventory(0).items[4].guid;
    stats::sync_player(&mut area.st, 0, 0);
    assert_eq!(deltas(&area), [on(GENERIC)]);
    area.st.units[0].states.clear_changes();
    area.warp_player_to_act(0, 95, 100, 1);
    stats::sync_player(&mut area.st, 0, 0);
    assert!(area.st.units[0].state(GENERIC));
    assert!(deltas(&area).is_empty());
    area.with_ctx(|ctx| ctx.break_item_guid(0, helm));
    assert!(!area.st.units[0].state(GENERIC));
    assert_eq!(deltas(&area), [off(GENERIC)]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn changed_state_layers_replace_group_lists_and_ignore_invalid_ids() {
    let (mut area, _) = loot_area(&[(b"cap ", |item| {
        equipped(1)(item);
        let mut list = ModList { flags: 0x40, ..Default::default() };
        list.add(STATE, GENERIC, 1);
        list.add(STATE, MONSTER, 1);
        list.add(STATE, 0xFFFF, 1);
        item.mods.push(list);
    })]);
    area.st.rules.states = installed_states();
    let player = &mut area.st.units[0];
    let strength = player.stat(stat::STRENGTH);
    let mut form = StatList::new(2, 500, player.kind, player.guid);
    form.state = 139;
    form.set_stat(stat::STRENGTH, 20, 0);
    player.states.attach(form);
    player.states.set_from_creation(&area.st.rules.states, 139);
    player.states.clear_changes();
    assert_eq!(player.stat(stat::STRENGTH), strength + 20);
    stats::sync_player(&mut area.st, 0, 0);
    let player = &area.st.units[0];
    assert!(!player.state(139) && player.states.by_state(139).is_none());
    assert_eq!(player.stat(stat::STRENGTH), strength);
    assert_eq!(deltas(&area), [off(139), on(GENERIC), on(MONSTER)]);

    area.st.units[0].states.clear_changes();
    let inv = area.st.loot.as_mut().unwrap().inventory(0);
    let list = inv.items[0].mods.last_mut().unwrap();
    list.set(STATE, GENERIC, 2);
    list.set(STATE, MONSTER, 0);
    stats::sync_player(&mut area.st, 0, 0);
    assert!(area.st.units[0].state(GENERIC));
    assert_eq!(deltas(&area), [off(MONSTER)]);
}

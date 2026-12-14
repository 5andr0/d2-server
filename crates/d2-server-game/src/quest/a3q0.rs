//! A3Q0 Spoke to Hratli. Messages 0x1D1 and 0x1D2 from Hratli (0xFD) complete the Act III
//! introduction.

use super::quests::handlers;
use super::{Args, Kind, MapAi, QuestData, Quests, Request, Seeds, SeqFilter, Spawn, StatusFilter, UnitRef, ev, gossip, int, qs, real, unit};

const HRATLI: i32 = 0xFD;
/// Sorceresses receive a separate greeting.
const SORCERESS: u8 = 1;

/// Hratli's dock and shop positions.
#[derive(Clone, Debug, Default)]
pub struct Data {
    pub hratli_spawned: bool,
    pub hratli_guid: u32,
    pub hratli_coords_valid: bool,
    pub has_hratli_coords: bool,
    pub hratli_x: i32,
    pub hratli_y: i32,
    pub hratli_map_ai_set: bool,
    pub map_ai: MapAi,
}

/// Set up the quest handlers and initial state.
pub fn init(quest: &mut QuestData) {
    quest.handlers = handlers(&[ev::NPC_MESSAGE, ev::NPC_ACTIVATE, ev::STARTED_GAME]);
    quest.gossip = gossip::A3Q0;
    quest.active = true;
    quest.state = 0;
    quest.prev = 0;
    quest.real = real::SPOKE_TO_HRATLI;
    quest.status = StatusFilter::False;
    quest.seq = SeqFilter::None;
    quest.sp.a3q0 = Data::default();
    quest.kind = Kind::Hratli;
}

pub fn call(q: &mut Quests, index: usize, event: u8, args: &Args, _seeds: &mut dyn Seeds) {
    let Some(player) = args.player else { return };
    match event {
        // Advance the quest for the selected dialogue message.
        ev::NPC_MESSAGE => {
            if args.old == HRATLI && (args.new == 0x1D1 || args.new == 0x1D2) {
                q.qset(player, real::SPOKE_TO_HRATLI, qs::COMPLETED);
                q.set_game_flag(real::SPOKE_TO_HRATLI, qs::JUST_COMPLETED);
            }
        }
        // Choose dialogue for the current NPC and quest state.
        ev::NPC_ACTIVATE => {
            if args.target.map_or(-1, |t| t.class) != HRATLI || q.qget(player, real::SPOKE_TO_HRATLI, qs::COMPLETED) {
                return;
            }
            let line = if q.players[player].class == SORCERESS { 1 } else { 0 };
            q.add_gossip(index, HRATLI, line);
        }
        // Restore quest progress from the starting player's record.
        ev::STARTED_GAME => {
            if q.qget(player, real::SPOKE_TO_HRATLI, qs::COMPLETED) {
                q.set_game_flag(real::SPOKE_TO_HRATLI, qs::JUST_COMPLETED);
            }
        }
        _ => {}
    }
}

/// Prompt for Hratli until the player completes the introduction.
pub fn active(q: &Quests, _index: usize, class: i32, player: usize) -> bool {
    class == HRATLI && !q.qget(player, real::SPOKE_TO_HRATLI, qs::COMPLETED)
}

/// Keep Hratli at the docks until the introduction is complete.
pub fn init_hratli_start(q: &mut Quests, room: Option<u32>, x: i32, y: i32, seeds: &mut dyn Seeds) {
    let Some(index) = q.find(int::SPOKE_TO_HRATLI) else { return };
    if q.game_flag(real::SPOKE_TO_HRATLI, qs::JUST_COMPLETED) {
        return;
    }
    let data = &q.list[index].sp.a3q0;
    if data.hratli_spawned && q.unit(unit::MONSTER, data.hratli_guid).is_some() {
        return;
    }
    let Some(hratli) = q.spawn(Spawn::MonsterAt { class: HRATLI, room, x, y, mode: 1, radius: -1, flags: 0 }, seeds) else { return };
    let data = &mut q.list[index].sp.a3q0;
    data.hratli_guid = hratli.guid;
    data.hratli_spawned = true;
}

/// Return Hratli's shop position after both markers have initialized.
pub fn hratli_coords(q: &Quests) -> Option<(i32, i32)> {
    let index = q.find(int::SPOKE_TO_HRATLI)?;
    let data = &q.list[index].sp.a3q0;
    (data.hratli_coords_valid && data.has_hratli_coords).then_some((data.hratli_x, data.hratli_y))
}

/// Place Hratli at his shop after the introduction.
pub fn init_hratli_end(q: &mut Quests, room: Option<u32>, x: i32, y: i32, seeds: &mut dyn Seeds) {
    let Some(index) = q.find(int::SPOKE_TO_HRATLI) else { return };
    let data = &mut q.list[index].sp.a3q0;
    data.hratli_coords_valid = true;
    data.hratli_x = x;
    data.hratli_y = y;
    if !q.game_flag(real::SPOKE_TO_HRATLI, qs::JUST_COMPLETED) || q.list[index].sp.a3q0.hratli_map_ai_set {
        return;
    }
    let data = &q.list[index].sp.a3q0;
    if data.hratli_spawned && q.unit(unit::MONSTER, data.hratli_guid).is_some() {
        q.list[index].sp.a3q0.has_hratli_coords = true;
        return;
    }
    let Some(hratli) = q.spawn(Spawn::MonsterAt { class: HRATLI, room, x, y, mode: 1, radius: -1, flags: 0 }, seeds) else { return };
    let data = &mut q.list[index].sp.a3q0;
    data.hratli_guid = hratli.guid;
    data.hratli_map_ai_set = true;
    q.request(Request::InitFlags { unit: hratli.unit() });
    transfer_map_ai(q, index, hratli.unit());
}

fn transfer_map_ai(q: &mut Quests, index: usize, unit: UnitRef) {
    q.list[index].sp.a3q0.map_ai.transfer(unit, &mut q.requests);
}

/// Register Hratli's preset map AI when it includes a position.
pub fn setup_hratli_map_ai(q: &mut Quests, positions: Vec<(i32, i32, i32)>) {
    let Some(index) = q.find(int::SPOKE_TO_HRATLI) else { return };
    q.list[index].sp.a3q0.map_ai.load(positions);
    let data = &q.list[index].sp.a3q0;
    if !data.hratli_map_ai_set {
        return;
    }
    let guid = data.hratli_guid;
    if q.unit(unit::MONSTER, guid).is_some() {
        transfer_map_ai(q, index, UnitRef { unit_type: unit::MONSTER, guid });
    }
}

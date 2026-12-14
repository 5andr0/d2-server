//! A2Q0 Spoke to Jerhyn. Jerhyn (0xC9, message 0xFD) completes the act introduction. Warriv in Lut
//! Gholein (0xF4, message 0x7D) explains the missed Cain rescue once.

use super::quests::handlers;
use super::{Args, Kind, QuestData, Quests, Seeds, SeqFilter, StatusFilter, ev, gossip, guid_add, guid_remove, int, qs, real};

const JERHYN: i32 = 0xC9;
const WARRIV: i32 = 0xF4;

/// Players who have heard Warriv's explanation.
#[derive(Clone, Debug, Default)]
pub struct Data {
    pub guids: Vec<u32>,
}

/// Set up the quest handlers and initial state.
pub fn init(quest: &mut QuestData) {
    quest.handlers = handlers(&[ev::NPC_MESSAGE, ev::NPC_ACTIVATE, ev::PLAYER_LEFT, ev::STARTED_GAME]);
    quest.gossip = gossip::A2Q0;
    quest.active = true;
    quest.state = 0;
    quest.prev = 0;
    quest.real = real::SPOKE_TO_JERHYN;
    quest.status = StatusFilter::False;
    quest.seq = SeqFilter::None;
    quest.kind = Kind::Jerhyn;
}

pub fn call(q: &mut Quests, index: usize, event: u8, args: &Args, _seeds: &mut dyn Seeds) {
    let Some(player) = args.player else { return };
    match event {
        ev::NPC_MESSAGE => match (args.old, args.new) {
            (JERHYN, 0xFD) => {
                q.qset(player, real::SPOKE_TO_JERHYN, qs::COMPLETED);
                q.set_game_flag(real::SPOKE_TO_JERHYN, qs::JUST_COMPLETED);
            }
            (WARRIV, 0x7D) => {
                let guid = q.players[player].guid;
                guid_add(&mut q.list[index].sp.a2q0.guids, guid);
            }
            _ => {}
        },
        ev::NPC_ACTIVATE => match args.target.map_or(-1, |t| t.class) {
            JERHYN => {
                if !q.qget(player, real::SPOKE_TO_JERHYN, qs::COMPLETED) {
                    q.add_gossip(index, JERHYN, 0);
                }
            }
            WARRIV => {
                let guid = q.players[player].guid;
                if q.qget(player, real::CAIN, qs::CANNOT_COMPLETE) && !q.list[index].sp.a2q0.guids.contains(&guid) {
                    q.add_gossip(index, WARRIV, 1);
                    // Remove this player from Cain's tracking list.
                    if let Some(cain) = q.find(int::CAIN) {
                        guid_remove(&mut q.list[cain].sp.a1q4.guids1, guid);
                    }
                }
            }
            _ => {}
        },
        ev::PLAYER_LEFT => {
            let guid = q.players[player].guid;
            guid_remove(&mut q.list[index].sp.a2q0.guids, guid);
        }
        ev::STARTED_GAME => {
            if q.qget(player, real::SPOKE_TO_JERHYN, qs::COMPLETED) {
                q.set_game_flag(real::SPOKE_TO_JERHYN, qs::JUST_COMPLETED);
            }
        }
        _ => {}
    }
}

/// Prompt for Jerhyn until the player completes the introduction.
pub fn active(q: &Quests, _index: usize, class: i32, player: usize) -> bool {
    class == JERHYN && !q.qget(player, real::SPOKE_TO_JERHYN, qs::COMPLETED)
}

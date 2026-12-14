//! A4Q0 Spoke to Tyrael. Message 0x298 from Tyrael (0x16F) completes the Act IV introduction.

use super::quests::handlers;
use super::{Args, Kind, QuestData, Quests, Seeds, SeqFilter, StatusFilter, ev, gossip, qs, real};

const TYRAEL: i32 = 0x16F;

/// Set up the quest handlers and initial state.
pub fn init(quest: &mut QuestData) {
    quest.handlers = handlers(&[ev::NPC_ACTIVATE, ev::NPC_MESSAGE]);
    quest.gossip = gossip::A4Q0;
    quest.active = true;
    quest.state = 0;
    quest.prev = 0;
    quest.real = real::SPOKE_TO_TYRAEL;
    quest.status = StatusFilter::False;
    quest.seq = SeqFilter::None;
    quest.kind = Kind::Tyrael;
}

pub fn call(q: &mut Quests, index: usize, event: u8, args: &Args, _seeds: &mut dyn Seeds) {
    let Some(player) = args.player else { return };
    match event {
        // Set Completed without setting the JustCompleted game flag.
        ev::NPC_MESSAGE => {
            if args.old == TYRAEL && args.new == 0x298 {
                q.qset(player, real::SPOKE_TO_TYRAEL, qs::COMPLETED);
            }
        }
        // Choose dialogue for the current NPC and quest state.
        ev::NPC_ACTIVATE => {
            if args.target.map_or(-1, |t| t.class) != TYRAEL || q.qget(player, real::SPOKE_TO_TYRAEL, qs::COMPLETED) {
                return;
            }
            q.add_gossip(index, TYRAEL, 0);
        }
        _ => {}
    }
}

/// Prompt for Tyrael until the player completes the introduction.
pub fn active(q: &Quests, _index: usize, class: i32, player: usize) -> bool {
    class == TYRAEL && !q.qget(player, real::SPOKE_TO_TYRAEL, qs::COMPLETED)
}

//! A4Q4 Spoke to Malachai. Halbu (0x198) offers gossip while Hell's Forge or Terror's End is open.

use super::quests::handlers;
use super::{Args, Kind, QuestData, Quests, Seeds, SeqFilter, StatusFilter, ev, gossip, int, qs, real};

const HALBU: i32 = 0x198;

/// Set up the quest handlers and initial state.
pub fn init(quest: &mut QuestData) {
    quest.handlers = handlers(&[ev::NPC_ACTIVATE]);
    quest.gossip = gossip::A4Q4;
    quest.active = true;
    quest.state = 0;
    quest.prev = 0;
    quest.real = real::SPOKE_TO_MALACHAI;
    quest.status = StatusFilter::False;
    quest.seq = SeqFilter::None;
    quest.kind = Kind::Malachai;
}

fn forge_open(q: &Quests, player: usize) -> bool {
    !q.qget(player, real::FORGE, qs::COMPLETED) && !q.qget(player, real::FORGE, qs::REWARD_AWAITS) && !q.qget(player, real::FORGE, qs::JUST_COMPLETED)
}

pub fn call(q: &mut Quests, index: usize, event: u8, args: &Args, _seeds: &mut dyn Seeds) {
    let Some(player) = args.player else { return };
    // Choose dialogue for the current NPC and quest state.
    if event != ev::NPC_ACTIVATE || args.target.map_or(-1, |t| t.class) != HALBU {
        return;
    }
    if forge_open(q, player) {
        q.add_gossip(index, HALBU, 0);
        return;
    }
    let killed = q.find(int::TERRORS_END).is_some_and(|te| q.list[te].sp.killed_broadcast);
    if !killed {
        q.add_gossip(index, HALBU, 1);
    }
}

/// Offer Halbu's gossip while Hell's Forge or Terror's End remains open.
pub fn active(q: &Quests, _index: usize, class: i32, player: usize) -> bool {
    if class != HALBU {
        return false;
    }
    forge_open(q, player) || (!q.qget(player, real::TERRORS_END, qs::JUST_COMPLETED) && !q.qget(player, real::TERRORS_END, qs::COMPLETED))
}

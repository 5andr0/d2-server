//! A2Q8 The second Lut Gholein guard (0x17A) speaks after The Tainted Sun and before The Seven
//! Tombs begins.

use super::quests::handlers;
use super::{Args, Kind, QuestData, Quests, Seeds, SeqFilter, StatusFilter, ev, gossip, int, qs, real};

const GUARD: i32 = 0x17A;

/// Set up the quest handlers and initial state.
pub fn init(quest: &mut QuestData) {
    quest.handlers = handlers(&[ev::NPC_MESSAGE, ev::NPC_ACTIVATE]);
    quest.gossip = gossip::A2Q8;
    quest.active = true;
    quest.state = 0;
    quest.prev = 0;
    quest.real = real::GUARD5_GOSSIP;
    quest.status = StatusFilter::False;
    quest.seq = SeqFilter::None;
    quest.kind = Kind::Guard5;
}

fn tombs_waiting(q: &Quests) -> bool {
    q.find(int::TOMBS).is_some_and(|i| q.list[i].not_intro && q.list[i].state < 2)
}

pub fn call(q: &mut Quests, index: usize, event: u8, args: &Args, _seeds: &mut dyn Seeds) {
    let Some(player) = args.player else { return };
    match event {
        ev::NPC_MESSAGE => {
            if args.old == GUARD && args.new == 0x12F {
                q.qset(player, real::GUARD5_GOSSIP, qs::COMPLETED);
            }
        }
        ev::NPC_ACTIVATE => {
            if args.target.map_or(-1, |t| t.class) != GUARD || !tombs_waiting(q) {
                return;
            }
            let sun_over = q.find(int::TAINTED_SUN).is_none_or(|i| !q.list[i].not_intro || q.list[i].state >= 4);
            if !sun_over || q.qget(player, real::TOMBS, qs::REWARD_AWAITS) || q.qget(player, real::TOMBS, qs::COMPLETED) {
                return;
            }
            q.add_gossip(index, GUARD, 0);
        }
        _ => {}
    }
}

/// Check The Tainted Sun's JustCompleted game flag.
pub fn active(q: &Quests, _index: usize, class: i32, player: usize) -> bool {
    class == GUARD
        && tombs_waiting(q)
        && q.game_flag(real::TAINTED_SUN, qs::JUST_COMPLETED)
        && !q.qget(player, real::TOMBS, qs::REWARD_AWAITS)
        && !q.qget(player, real::TOMBS, qs::COMPLETED)
}

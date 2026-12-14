//! A2Q7 Guard gossip in Lut Gholein. The first guard (0x179) uses the player's seed and Radament
//! progress to choose between lines 0..=1 and 2..=4. See [`super::a2q6`] for The Seven Tombs.

use super::quests::handlers;
use super::{Args, Kind, QuestData, Quests, Seeds, SeqFilter, StatusFilter, ev, gossip, int, qs, real};

const GUARD: i32 = 0x179;

/// Track whether the guard has pending dialogue.
#[derive(Clone, Debug, Default)]
pub struct Data {
    pub gossip_awaits: bool,
}

/// Set up the quest handlers and initial state.
pub fn init(quest: &mut QuestData) {
    quest.handlers = handlers(&[ev::NPC_MESSAGE, ev::NPC_ACTIVATE, ev::MONSTER_KILLED]);
    quest.gossip = gossip::A2Q7;
    quest.active = true;
    quest.state = 0;
    quest.prev = 0;
    quest.real = real::GUARD4_GOSSIP;
    quest.status = StatusFilter::False;
    quest.seq = SeqFilter::None;
    quest.kind = Kind::Guard4;
}

pub fn call(q: &mut Quests, index: usize, event: u8, args: &Args, seeds: &mut dyn Seeds) {
    match event {
        ev::NPC_DEACTIVATE => {
            // Clear the pending conversation when the guard finishes.
            if args.target.map(|t| t.class) == Some(GUARD) && q.list[index].sp.a2q7.gossip_awaits {
                q.list[index].sp.a2q7.gossip_awaits = false;
                q.list[index].clear(ev::NPC_DEACTIVATE);
            }
        }
        ev::NPC_MESSAGE => {
            let Some(player) = args.player else { return };
            if args.old != GUARD {
                return;
            }
            if args.new != 0x3B && args.new != 0x3C {
                q.qset(player, real::GUARD4_GOSSIP, qs::COMPLETED);
                return;
            }
            q.qset(player, real::GUARD4_GOSSIP, qs::JUST_COMPLETED);
            q.list[index].handlers |= 1 << ev::NPC_DEACTIVATE;
        }
        ev::NPC_ACTIVATE => npc_activate(q, index, args, seeds),
        _ => {}
    }
}

/// Choose dialogue for the current NPC and quest state.
fn npc_activate(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    let Some(player) = args.player else { return };
    if args.target.map(|t| t.class) != Some(GUARD) {
        return;
    }
    let client = q.players[player].client;
    if !q.qget(player, real::GUARD4_GOSSIP, qs::COMPLETED) {
        let radament = q.qget(player, real::RADAMENT, qs::COMPLETED)
            || q.qget(player, real::RADAMENT, qs::JUST_COMPLETED)
            || q.qget(player, real::RADAMENT, qs::REWARD_AWAITS)
            || q.game_flag(real::RADAMENT, qs::JUST_COMPLETED);
        if !radament {
            if q.find(int::RADAMENT).is_some_and(|i| !q.list[i].not_intro) {
                let line = seeds.player_seed(client).map_or(0, |seed| seed.draw_below(3));
                q.add_gossip(index, GUARD, line as usize + 2);
                return;
            }
            if !q.qget(player, real::GUARD4_GOSSIP, qs::JUST_COMPLETED) {
                let line = seeds.player_seed(client).map_or(0, |seed| seed.draw_below(2));
                q.add_gossip(index, GUARD, line as usize);
                return;
            }
        }
    }
    let line = seeds.player_seed(client).map_or(0, |seed| seed.draw() % 3);
    q.add_gossip(index, GUARD, line as usize + 2);
}

/// Prompt for the guard's first conversation or a fresh Radament completion.
pub fn active(q: &Quests, _index: usize, class: i32, player: usize) -> bool {
    if class != GUARD {
        return false;
    }
    let completed = q.qget(player, real::GUARD4_GOSSIP, qs::COMPLETED);
    if !completed && !q.qget(player, real::GUARD4_GOSSIP, qs::JUST_COMPLETED) {
        return true;
    }
    q.qget(player, real::RADAMENT, qs::JUST_COMPLETED) && !completed
}
